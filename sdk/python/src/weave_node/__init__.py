# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Python node SDK (manifest P5).

A node written against this package is plain Python: no Qt, no host
internals, no dependencies at all. The same file runs

* **in a host's process** -- anything with a Python imports it and reads
  its declaration (``weave-declaration-2``), as Weave's Python half does;
* **in a worker** -- ``python -m weave_node.worker NODES.py`` speaks
  ``weave-node 2.0``'s child-process binding over standard input and
  output, so a host with no Python of its own (the Rust-only Weave)
  serves a node file, or every module of a plugin set's package, this
  way. A crash takes the worker down, not the host, and a reload starts
  a new worker on the file as it is now (Python cannot reload modules in
  place safely).

Two ways to write a node:

* a function, with :func:`node`. Its parameters become ports and
  controls: an annotated parameter is an input, a default makes a
  control (a plain ``2.0`` becomes a :class:`Float`, or give a control
  yourself), and both make an input whose control stands in while it is
  unconnected. ``outputs`` names what it returns::

      from weave_node import node, Float

      @node(outputs={"y": "float"}, category="Math", description="x times k",
            examples=[{"inputs": {"x": 2.0}, "params": {"k": 3.0}, "outputs": {"y": 6.0}}])
      def Gain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
          return x * k

* a class, as :class:`NodeDef` (re-exported here) with ``@register``.

``examples`` are what the conformance lint (tier 2, ``weave-conform``)
runs; ``capabilities`` what the node uses beyond compute (checked against
its set's). :func:`declarations` gives a module's declarations
(``weave-declaration-2``), :func:`check` lints them (tier 1, where the
Rust linter is installed) and the code (tier 3, :mod:`weave_node.lint`).
``python -m weave_node`` does both from a shell; ``weave-node-py`` is the
installed command of the same thing.
"""
from __future__ import annotations

import importlib.util
import inspect
import os
import sys
from pathlib import Path
from typing import Any, Callable, Dict, List, Mapping, Optional, Sequence, Tuple, Union

from weave_node.spec.definition import ComputeContext, Execution, NodeDef, SpecError
from weave_node.spec.fields import (Action, Bool, Choice, Display, Float, Heading, Input, Int, Output,
                               Progress, Separator, Text, ValueControl)

__all__ = [
    "node", "register", "NodeDef", "ComputeContext", "Execution", "SpecError",
    "Input", "Output", "Float", "Int", "Bool", "Choice", "Text", "Display", "Progress", "Action",
    "Separator", "Heading",
    "definitions", "declarations", "load", "check", "SDK_VERSION",
]

#: The SDK's own version: what a node written against it may rely on.
SDK_VERSION = "1.0"

_TYPES = {float: "float", int: "int", bool: "bool", str: "string", bytes: "bytes", list: "list",
          dict: "dict", tuple: "tuple", set: "set", complex: "number"}


def _datatype(annotation: Any) -> str:
    if annotation is inspect.Parameter.empty or annotation is None:
        return "any"
    if isinstance(annotation, str):
        # An annotation left as text (``from __future__ import annotations``,
        # or written quoted): its last dotted part names the type, so
        # ``"np.ndarray"`` is an ndarray as ``np.ndarray`` is.
        base = annotation.strip().rsplit(".", 1)[-1]
        names = {t.__name__: d for t, d in _TYPES.items()}
        if base == "ndarray":
            return "ndarray"
        return names.get(base, annotation)
    if annotation in _TYPES:
        return _TYPES[annotation]
    name = getattr(annotation, "__name__", "")
    if name == "ndarray":
        return "ndarray"
    return "any"


def _control_for(name: str, default: Any) -> Optional[ValueControl]:
    if isinstance(default, ValueControl):
        if default.name != name:
            raise SpecError(f"the control for parameter {name!r} is named {default.name!r}")
        return default
    if isinstance(default, bool):
        return Bool(name, default=default)
    if isinstance(default, int):
        return Int(name, default=default)
    if isinstance(default, float):
        return Float(name, default=default)
    if isinstance(default, str):
        return Text(name, default=default)
    return None


def _outputs(outputs: Union[None, str, Sequence[str], Mapping[str, str]], fn: Callable) -> Tuple[Output, ...]:
    if outputs is None:
        ret = inspect.signature(fn).return_annotation
        return (Output("out", _datatype(ret)),)
    if isinstance(outputs, str):
        return (Output(outputs, "any"),)
    if isinstance(outputs, Mapping):
        return tuple(Output(n, _datatype(t)) for n, t in outputs.items())
    return tuple(Output(n, "any") for n in outputs)


def register(cls: type) -> type:
    """Mark a :class:`NodeDef` subclass as a node of this module.

    The standalone SDK keeps no registry: it is Qt-free and host-free, so
    there is nothing to register *into*.  :func:`definitions` finds a
    module's nodes by looking at the module itself, and a host that has a
    registry of its own registers what it finds.  Decorating is what makes
    a class a node here, so this only marks it and returns it.
    """
    cls.__weave_sdk__ = True
    return cls


def node(fn: Optional[Callable] = None, *, outputs: Union[None, str, Sequence[str], Mapping[str, str]] = None,
         name: Optional[str] = None, category: Union[None, str, Sequence[str]] = None, description: str = "",
         tags: Sequence[str] = (), examples: Sequence[Mapping[str, Any]] = (), capabilities: Sequence[str] = (),
         state_api: int = 2, execution: Execution = Execution.ACTIVE,
         controls: Sequence[Any] = ()) -> Any:
    """Make a node of the function *fn* (see the module's docs): a
    :class:`NodeDef` subclass named after it, registered with Weave.

    *outputs*: a name, names, or ``{name: datatype}``; without it, one
    output ``out`` typed by the return annotation. A function with one
    output returns its value; with several, a dict (or a tuple in their
    order). *category* is ``"Class"`` or ``("Class", "Subclass")``.
    *controls* are extra rows (separators, headings, displays) after the
    parameters'. *ctx* -- a parameter named ``ctx`` gets the
    :class:`ComputeContext`.
    """
    if fn is None:
        return lambda f: node(f, outputs=outputs, name=name, category=category, description=description,
                              tags=tags, examples=examples, capabilities=capabilities, state_api=state_api,
                              execution=execution, controls=controls)
    sig = inspect.signature(fn)
    inputs: List[Input] = []
    rows: List[Any] = []
    wants_ctx = False
    for p in sig.parameters.values():
        if p.name == "ctx":
            wants_ctx = True
            continue
        if p.kind in (p.VAR_POSITIONAL, p.VAR_KEYWORD):
            raise SpecError(f"{fn.__qualname__}: *{p.name} cannot be a port")
        has_default = p.default is not inspect.Parameter.empty
        control = _control_for(p.name, p.default) if has_default else None
        if has_default and control is None and p.default is not None:
            raise SpecError(f"{fn.__qualname__}: the default of {p.name!r} makes no control "
                            f"(give a number, a bool, a string or a control)")
        if p.annotation is not inspect.Parameter.empty or not has_default:
            inputs.append(Input(p.name, _datatype(p.annotation)))
        if control is not None:
            rows.append(control)
    outs = _outputs(outputs, fn)
    names = [o.name for o in outs]
    if isinstance(category, str):
        klass, sub = category, None
    elif category:
        klass, sub = (list(category) + [None])[:2]
    else:
        klass, sub = "Plugins", None

    def compute(self: NodeDef, values: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        kwargs = {k: values.get(k) for k in sig.parameters if k != "ctx"}
        if wants_ctx:
            kwargs["ctx"] = ctx
        result = fn(**kwargs)
        if len(names) == 1 and not (isinstance(result, dict) and set(result) == set(names)):
            return {names[0]: result}
        if isinstance(result, tuple):
            return dict(zip(names, result, strict=False))
        if isinstance(result, dict):
            return result
        raise TypeError(f"{fn.__qualname__} returned {type(result).__name__}; it has outputs {names}")

    attrs: Dict[str, Any] = {
        "__module__": fn.__module__,
        "__qualname__": name or fn.__qualname__,
        "__doc__": fn.__doc__ or description,
        "node_name": name or fn.__name__,
        "node_class": klass,
        "node_subclass": sub,
        "node_description": description or (inspect.getdoc(fn) or "").split("\n")[0],
        "node_tags": list(tags),
        "node_examples": [dict(e) for e in examples],
        "node_capabilities": list(capabilities),
        "node_state_api": int(state_api),
        "execution": execution,
        "inputs": tuple(inputs),
        "outputs": outs,
        "controls": tuple(rows) + tuple(controls),
        "compute": compute,
        "__wrapped__": fn,
    }
    cls = type(name or fn.__name__, (NodeDef,), attrs)
    return register(cls)


# ── finding a module's nodes ─────────────────────────────────────────────

def load(path: Union[str, os.PathLike], name: Optional[str] = None) -> Any:
    """Import the file at *path* as a module (its folder on ``sys.path``,
    so it can import its neighbours)."""
    path = Path(path).resolve()
    name = name or f"weave_sdk_module_{path.stem}"
    folder = str(path.parent)
    if folder not in sys.path:
        sys.path.insert(0, folder)
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise ImportError(f"{path} is not a Python module")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    # From the source, never a cached .pyc: a file rewritten within the
    # same second at the same size would otherwise load stale (a reload).
    code = compile(path.read_bytes(), str(path), "exec")
    exec(code, module.__dict__)
    return module


def definitions(module: Any) -> List[type]:
    """The :class:`NodeDef` subclasses *module* defines (not imports), in
    the order they appear."""
    if isinstance(module, (str, os.PathLike)):
        module = load(module) if str(module).endswith(".py") else importlib.import_module(str(module))
    out = []
    for value in vars(module).values():
        if (isinstance(value, type) and issubclass(value, NodeDef) and value is not NodeDef
                and value.__module__ == module.__name__ and value not in out):
            out.append(value)
    return out


def package_definitions(folder: Union[str, os.PathLike]) -> List[type]:
    """The :class:`NodeDef` subclasses the modules of the package in
    *folder* define, the package first, then its modules and subpackages
    (skipping ``widgets`` and Qt-only modules, as a worker serves a set's
    ``python`` component). Enclosing packages (e.g. ``weave.plugins.numpy``)
    are preserved so suite folder names do not shadow third-party libraries."""
    import importlib
    import pkgutil

    from weave_node.lint import is_qt_import

    folder = Path(folder).resolve()
    parts = [folder.name]
    cur = folder
    while (cur.parent / "__init__.py").is_file():
        cur = cur.parent
        parts.append(cur.name)
    parts.reverse()
    pkg_name = ".".join(parts)
    sys_entry = str(cur.parent)
    if sys_entry not in sys.path:
        sys.path.insert(0, sys_entry)

    package = importlib.import_module(pkg_name)
    modules = [package]

    package_path = getattr(package, "__path__", None)
    if package_path is not None:
        prefix = pkg_name + "."

        def _walk(paths: Any, cur_prefix: str) -> None:
            for info in pkgutil.iter_modules(list(paths), cur_prefix):
                rel_parts = info.name[len(prefix):].split(".")
                if "widgets" in rel_parts or "__pycache__" in rel_parts:
                    continue
                try:
                    mod = importlib.import_module(info.name)
                except ImportError as exc:
                    if is_qt_import(getattr(exc, "name", None) or ""):
                        continue
                    raise
                modules.append(mod)
                if info.ispkg:
                    sub_path = getattr(mod, "__path__", None)
                    if sub_path is not None:
                        _walk(sub_path, info.name + ".")

        _walk(package_path, prefix)

    out: List[type] = []
    for module in modules:
        out.extend(d for d in definitions(module) if d not in out)
    return out


def declarations(module: Any, provider: str = "python") -> List[Dict[str, Any]]:
    """The declarations (``weave-declaration-2``) of *module*'s nodes."""
    from weave_node.spec.declaration import declare
    out = []
    for defn in definitions(module):
        d = declare(defn)
        d["provider"] = provider
        out.append(d)
    return out


def check(target: Union[str, os.PathLike], plugin: str = "") -> List[Dict[str, Any]]:
    """Lint a node file or module: its declarations (tier 1, ``weave-lint``)
    and its code (tier 3, :func:`weave_node.lint.lint_file`). Findings are
    ``{rule, severity, plugin, kind, location, message, fix}``."""
    from weave_node.lint import lint_file
    path = Path(target)
    module = load(path) if path.suffix == ".py" else importlib.import_module(str(target))
    found: List[Dict[str, Any]] = []
    decls = declarations(module)
    if decls:
        from weave_node.spec.declaration import lint
        try:
            found.extend(lint(decls, plugin=plugin))
        except RuntimeError as exc:
            # Tier 1 needs the Rust linter; tier 3 does not.
            print(f"weave_node: declaration lint skipped: {exc}", file=sys.stderr)
    source = Path(getattr(module, "__file__", "") or "")
    if source.suffix == ".py":
        found.extend(lint_file(source, plugin=plugin))
    return found

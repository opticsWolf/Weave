# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

SDK nodes as a WASM component (manifest P5, the componentize-py trial).

``python -m weave_node component NODES.py -o NODES.wasm`` builds a
``weave:node 1.1`` component of the nodes *NODES.py* defines, with
componentize-py: CPython compiled to WASI with the file, this SDK and the
pure-Python part of ``weave_node.spec`` inside. The component is sandboxed like
any other (``provider = "wasm"``) and hot-reloads like one.

What it can hold is what componentize-py can: pure Python. A module with
C extensions (NumPy among them) does not build unless a WASI build of the
extension is supplied, so arrays reach a component node as Python lists
(``array.array`` of the right type code, reshaped to nested lists for
more than one axis) and leave it as lists. Use a worker
(``weave_node.worker``) for nodes that need NumPy. See the trial's
numbers in ``docs/RUST_UNTANGLE_PLAN.md`` (P5).

This module is the component's side: :func:`world` makes the
``WitWorld`` class componentize-py binds, from the generated bindings.
The class itself is the binding's shape and nothing more: each of its
four exports is one line onto the helper that answers it --
:func:`_describe` and :func:`_declarations` for what the nodes are,
:func:`_compute` and :func:`_migrate` for what they do -- and the value
conversions those need are :func:`_to_py` and :func:`_from_py`.
"""
from __future__ import annotations

import array
import json
import os
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence

#: dtype -> array type code (bool as unsigned bytes).
_CODES = {"bool": "B", "int8": "b", "int16": "h", "int32": "i", "int64": "q", "uint8": "B", "uint16": "H",
          "uint32": "I", "uint64": "Q", "float32": "f", "float64": "d"}


def _nest(flat: List[Any], shape: Sequence[int]) -> Any:
    if len(shape) <= 1:
        return flat
    step = len(flat) // shape[0] if shape[0] else 0
    return [_nest(flat[i * step:(i + 1) * step], shape[1:]) for i in range(shape[0])]


class _HostCtx:
    """The :class:`weave_node.spec.ComputeContext` of one component compute.

    A component has no stdout and no ports of its own: what a node shows
    and reports goes to the host, and its streams are dropped.
    """

    def __init__(self, host: Any) -> None:
        self._host = host

    def display(self, name: str, value: Any) -> None:
        self._host.status(f"{name}: {value}")

    def is_cancelled(self) -> bool:
        return self._host.cancelled()

    def stream(self, port: str, value: Any, throttle_ms: Optional[int] = None) -> None:
        pass

    def progress(self, percent: int) -> None:
        self._host.progress(max(0.0, min(1.0, float(percent) / 100.0)))


def _to_py(types: Any, v: Any) -> Any:
    """The Python a component node computes on, for the WIT value *v*."""
    if isinstance(v, types.Value_None_):
        return None
    if isinstance(v, (types.Value_Boolean, types.Value_Int, types.Value_Float, types.Value_Text)):
        return v.value
    if isinstance(v, types.Value_Json):
        return json.loads(v.value)
    if isinstance(v, types.Value_Array):
        blob = v.value
        dtype, shape = blob.dtype(), list(blob.shape())
        code = _CODES.get(dtype)
        if code is None:
            raise TypeError(f"an array of {dtype} cannot reach a component node")
        a = array.array(code)
        n = 1
        for s in shape:
            n *= s
        a.frombytes(blob.read_values(0, n * a.itemsize))
        if sys.byteorder != "little":
            a.byteswap()
        flat = [bool(x) for x in a] if dtype == "bool" else a.tolist()
        return _nest(flat, shape)
    raise TypeError(f"not a value: {v!r}")


def _from_py(types: Any, v: Any) -> Any:
    """The WIT value the host receives, for a Python value a node returned."""
    if v is None:
        return types.Value_None_()
    if isinstance(v, bool):
        return types.Value_Boolean(v)
    if isinstance(v, int):
        return types.Value_Int(v)
    if isinstance(v, float):
        return types.Value_Float(v)
    if isinstance(v, str):
        return types.Value_Text(v)
    if isinstance(v, array.array) and v.typecode == "d":
        return types.Value_Array(types.Blob("float64", [len(v)], v.tobytes()))
    return types.Value_Json(json.dumps(v))


def _describe(types: Any, declare: Any, defs: Dict[str, type]) -> List[Any]:
    """``describe``: one declaration structure per node definition."""
    return [_declaration(types, declare(d)) for d in defs.values()]


def _declaration(types: Any, decl: Dict[str, Any]) -> Any:
    """The ``types.Declaration`` of one ``declare()`` record."""
    return types.Declaration(
        kind=decl["kind"], version=str(decl["meta"].get("version") or "1"),
        inputs=[types.Port(p["name"], p["type"], False) for p in decl["ports"]["inputs"]],
        outputs=[types.Port(p["name"], p["type"], False) for p in decl["ports"]["outputs"]],
        params_schema=json.dumps(decl["controls"]), state_api=int(decl["state"]["api"]),
        capabilities=list(decl["capabilities"]))


def _declarations(declare: Any, defs: Dict[str, type]) -> str:
    """``declarations``: the JSON the process worker's ``describe`` also sends."""
    out = []
    for d in defs.values():
        decl = declare(d)
        decl["provider"] = "wasm"
        out.append(decl)
    return json.dumps(out)


@dataclass(frozen=True)
class _ComputeCall:
    """One ``compute`` export call of a component: the request (the *kind*
    computed, its *inputs*, *params* and saved *state*) and the bindings
    that serve it (the generated *types*, the imported *host*, the world's
    *defs* and componentize-py's *Err*). One record, so a call reads as
    what it is instead of eight arguments in a row."""

    types: Any
    host: Any
    defs: Dict[str, type]
    Err: Any
    kind: str
    inputs: List[Any]
    params: str
    state: Optional[str]


def _compute(call: _ComputeCall) -> List[Any]:
    """``compute``: one compute of ``call.kind``, its result as WIT values."""
    defn = call.defs.get(call.kind)
    if defn is None:
        raise call.Err(f"no node {call.kind!r} here")
    try:
        values: Dict[str, Any] = dict(json.loads(call.params) if call.params else {})
        for name, v in call.inputs:
            py = _to_py(call.types, v)
            if py is not None or name not in values:
                values[name] = py
        node = defn()
        before = json.loads(call.state) if call.state else None
        if before:
            node.set_state(before)
        result = node.compute(values, _HostCtx(call.host))
        after = node.get_state()
        if after and after != before:
            call.host.set_state(json.dumps(after))
        return [(o.name, _from_py(call.types, result.get(o.name))) for o in defn.outputs if o.name in result]
    except call.Err:
        raise
    except Exception as exc:  # noqa: BLE001 - a node's failure is the compute's result
        raise call.Err(f"{type(exc).__name__}: {exc}") from exc


def _migrate(defs: Dict[str, type], Err: Any, kind: str, from_api: int, state: str) -> str:
    """``migrate``: *state* through the definition's ``migrate_state``, if it has one."""
    hook = getattr(defs.get(kind), "migrate_state", None)
    if callable(hook):
        try:
            return json.dumps(hook(json.loads(state) if state else {}, from_api))
        except Exception as exc:  # noqa: BLE001
            raise Err(f"{type(exc).__name__}: {exc}") from exc
    return state


def world(module: Any) -> type:
    """The ``WitWorld`` export class for the SDK nodes of *module*
    (call inside a componentize-py build, where ``wit_world`` exists)."""
    import wit_world
    from componentize_py_types import Err
    from wit_world.imports import host, types

    from weave_node import definitions
    from weave_node.spec.declaration import declare

    defs = {d.__name__: d for d in definitions(module)}

    class WitWorld(wit_world.WitWorld):
        def describe(self) -> List[Any]:
            return _describe(types, declare, defs)

        def declarations(self) -> str:
            return _declarations(declare, defs)

        def compute(self, kind: str, inputs: List[Any], params: str, state: Optional[str]) -> List[Any]:
            return _compute(_ComputeCall(types, host, defs, Err, kind, inputs, params, state))

        def migrate(self, kind: str, from_api: int, state: str) -> str:
            return _migrate(defs, Err, kind, from_api, state)

    return WitWorld


#: The app module a build compiles: it imports the node file and binds it.
_APP = '''\
import os
os.environ["WEAVE_HEADLESS"] = "1"
os.environ["WEAVE_SDK_WORKER"] = "1"
import {module} as _nodes
from weave_node.component import world as _world
WitWorld = _world(_nodes)
'''


def _checkout_root() -> Path:
    """The Weave checkout this SDK lies in: the nearest parent holding the
    Cargo workspace and its ``crates`` folder (this package sits at
    ``sdk/python/src``), or the folder two levels up when it is installed
    elsewhere."""
    for parent in Path(__file__).resolve().parents:
        if (parent / "Cargo.toml").is_file() and (parent / "crates").is_dir():
            return parent
    return Path(__file__).resolve().parents[1]


def wit_dir() -> Path:
    """weave-node 1.1's WIT, from the checkout this SDK lies in."""
    here = _checkout_root() / "crates/weave-contracts/contracts/weave-node/1.1"
    if here.is_dir():
        return here
    raise FileNotFoundError("weave-node 1.1's WIT (crates/weave-contracts/contracts/weave-node/1.1)")


def build(nodes: os.PathLike, out: os.PathLike, extra_paths: Sequence[os.PathLike] = ()) -> Dict[str, Any]:
    """Build the nodes file *nodes* into the component *out* with
    componentize-py. Returns ``{"out", "bytes", "seconds"}``."""
    import time
    exe = shutil.which("componentize-py")
    if exe is None:
        raise FileNotFoundError("componentize-py (pip install componentize-py)")
    nodes = Path(nodes).resolve()
    # The ``src`` folder, which holds this package: one level up from it.
    weave_root = Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory(prefix="weave-component-") as tmp:
        (Path(tmp) / "weave_component_app.py").write_text(_APP.format(module=nodes.stem))
        cmd = [exe, "-d", str(wit_dir()), "-w", "node", "componentize",
               "-p", tmp, "-p", str(nodes.parent), "-p", str(weave_root)]
        for p in extra_paths:
            cmd += ["-p", str(p)]
        cmd += ["weave_component_app", "-o", str(out)]
        t = time.monotonic()
        done = subprocess.run(cmd, capture_output=True, text=True)
        seconds = time.monotonic() - t
    if done.returncode != 0:
        raise RuntimeError(f"componentize-py failed:\n{done.stderr[-4000:]}")
    return {"out": str(out), "bytes": Path(out).stat().st_size, "seconds": seconds}

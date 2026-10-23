# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Frames and values of ``weave-node 1.1``'s child-process binding
(``contracts/weave-node/1.1/process.md``), in Python.

A frame is a little-endian ``u32`` header length, a JSON header, a
little-endian ``u64`` payload length and the payload. A value in a header
is a one-key object (``{"float": 0.5}``, ``{"array": {...}}``); an array's
elements are in the frame's payload (under :data:`INLINE_LIMIT` bytes) or
in a shared-memory file the receiver maps and unlinks. Arrays need NumPy;
everything else is the standard library.
"""
from __future__ import annotations

import itertools
import json
import math
import mmap
import os
import struct
import tempfile
from typing import IO, Any, Dict, List, Optional, Sequence, Tuple

#: Arrays at least this many bytes go through shared memory.
INLINE_LIMIT = 4096

#: The dtypes the contract carries (NumPy's names).
DTYPES = ("bool", "int8", "int16", "int32", "int64", "uint8", "uint16", "uint32", "uint64",
          "float32", "float64", "complex64", "complex128")

Frame = Tuple[Dict[str, Any], bytes]

_counter = itertools.count()


def shm_dir() -> str:
    """``/dev/shm`` where it exists, else the temporary directory."""
    return "/dev/shm" if os.path.isdir("/dev/shm") else tempfile.gettempdir()


def write_frame(out: IO[bytes], header: Dict[str, Any], payload: bytes = b"") -> None:
    head = json.dumps(header, separators=(",", ":"), allow_nan=False).encode("utf-8")
    out.write(struct.pack("<I", len(head)))
    out.write(head)
    out.write(struct.pack("<Q", len(payload)))
    out.write(payload)
    out.flush()


def _read_exact(inp: IO[bytes], n: int) -> Optional[bytes]:
    chunks, got = [], 0
    while got < n:
        b = inp.read(n - got)
        if not b:
            return None
        chunks.append(b)
        got += len(b)
    return b"".join(chunks)


def read_frame(inp: IO[bytes]) -> Optional[Frame]:
    """The next frame, or ``None`` at the end of the stream."""
    raw = _read_exact(inp, 4)
    if raw is None:
        return None
    head = _read_exact(inp, struct.unpack("<I", raw)[0])
    raw = _read_exact(inp, 8) if head is not None else None
    if raw is None:
        raise EOFError("a frame cut short")
    payload = _read_exact(inp, struct.unpack("<Q", raw)[0])
    if payload is None:
        raise EOFError("a frame cut short")
    return json.loads(head.decode("utf-8")), payload


class Outgoing:
    """Values on their way out: the frame's payload and the shared-memory
    files written for it."""

    def __init__(self) -> None:
        self.payload = bytearray()
        self.files: List[str] = []

    def value(self, v: Any) -> Dict[str, Any]:
        if v is None:
            return {"none": None}
        if isinstance(v, bool):
            return {"bool": v}
        if isinstance(v, int):
            return {"int": v}
        if isinstance(v, float):
            if math.isnan(v):
                return {"float": "nan"}
            if math.isinf(v):
                return {"float": "inf" if v > 0 else "-inf"}
            return {"float": v}
        if isinstance(v, str):
            return {"text": v}
        np = _numpy()
        if np is not None:
            if isinstance(v, np.generic):
                return self.value(v.item())
            if isinstance(v, np.ndarray):
                return {"array": self._array(np, v)}
        return {"json": json.dumps(_plain(v))}

    def _array(self, np: Any, a: Any) -> Dict[str, Any]:
        name = a.dtype.name
        if name not in DTYPES:
            raise TypeError(f"an array of {name} cannot go to the host (dtypes: {', '.join(DTYPES)})")
        data = np.ascontiguousarray(a, dtype=a.dtype.newbyteorder("<") if a.dtype.byteorder == ">" else a.dtype)
        raw = data.tobytes()
        desc: Dict[str, Any] = {"dtype": name, "shape": list(a.shape), "len": len(raw)}
        if len(raw) < INLINE_LIMIT:
            desc["offset"] = len(self.payload)
            self.payload += raw
        else:
            path = os.path.join(shm_dir(), f"weave-node-{os.getpid()}-{next(_counter)}-{os.urandom(4).hex()}")
            fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
            try:
                os.ftruncate(fd, len(raw))
                with mmap.mmap(fd, len(raw)) as m:
                    m[:] = raw
            finally:
                os.close(fd)
            desc["shm"] = path
            self.files.append(path)
        return desc

    def values(self, items: Sequence[Tuple[str, Any]]) -> List[List[Any]]:
        return [[name, self.value(v)] for name, v in items]

    def discard(self) -> None:
        for f in self.files:
            try:
                os.unlink(f)
            except OSError:
                pass
        self.files.clear()


def _plain(v: Any) -> Any:
    """*v* as JSON data (tuples and sets as lists, NumPy scalars as numbers)."""
    if isinstance(v, dict):
        return {str(k): _plain(x) for k, x in v.items()}
    if isinstance(v, (list, tuple, set, frozenset)):
        return [_plain(x) for x in v]
    np = _numpy()
    if np is not None:
        if isinstance(v, np.generic):
            return v.item()
        if isinstance(v, np.ndarray):
            return v.tolist()
    if isinstance(v, float) and not math.isfinite(v):
        return None
    return v


def _numpy() -> Any:
    try:
        import numpy
        return numpy
    except ImportError:  # pragma: no cover - arrays need NumPy
        return None


def read_value(j: Dict[str, Any], payload: bytes) -> Any:
    """A value from its header form and the frame's payload. An array in
    shared memory is mapped (and its file unlinked), not copied."""
    ((kind, v),) = j.items()
    if kind == "none":
        return None
    if kind in ("bool", "int", "text"):
        return v
    if kind == "float":
        return float(v)  # "nan", "inf" and "-inf" read as themselves
    if kind == "json":
        return json.loads(v)
    if kind == "array":
        np = _numpy()
        if np is None:
            raise TypeError("an array needs NumPy in the worker")
        dtype = np.dtype(v["dtype"]).newbyteorder("<")
        n = int(v["len"])
        if "shm" in v:
            path = v["shm"]
            fd = os.open(path, os.O_RDONLY)
            try:
                buf = mmap.mmap(fd, n, access=mmap.ACCESS_READ) if n else b""
            finally:
                os.close(fd)
                try:
                    os.unlink(path)
                except OSError:
                    pass
        else:
            at = int(v["offset"])
            buf = payload[at:at + n]
        return np.frombuffer(buf, dtype=dtype).reshape(v["shape"])
    raise ValueError(f"{kind!r} is not a value kind")


def read_values(items: Sequence[Sequence[Any]], payload: bytes) -> List[Tuple[str, Any]]:
    return [(str(name), read_value(value, payload)) for name, value in items]

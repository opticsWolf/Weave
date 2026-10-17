# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only
"""
import re
import json
import os
from pathlib import Path
from datetime import datetime
from enum import Enum
from dataclasses import dataclass, field
from typing import ClassVar, Dict, Optional, Type, Tuple, Union, Callable, Any

# Qt-backed port types (QImage, QPixmap, Color) exist only where Qt does.
# Everything else in this module -- the type table, the cast table and
# ``convert_for_port`` -- is plain Python, and the Qt-free engine reaches
# it on every input gather, so a missing PySide6 must not break import.
try:
    from PySide6.QtGui import QColor, QImage, QPixmap
    HAS_QT = True
except ImportError:  # headless install
    QColor = QImage = QPixmap = None  # type: ignore[assignment,misc]
    HAS_QT = False

from weave.logger import get_logger
log = get_logger("PortRegistry")

# --- Type Definitions ---
ConverterFunc = Callable[[Any], Any]
ValidatorFunc = Callable[[Any], bool]


@dataclass(frozen=True)
class PortType:
    """
    Advanced Port Definition.
    Integrates Visuals (Color Index), Logic (Validators), and Casting (Inheritance).

    The ``color_index`` field is a zero-based index into the active theme's
    ``trace_color_palette`` (managed by the StyleManager under
    ``StyleCategory.TRACE``).  Call ``PortRegistry.resolve_color(color_index)``
    to obtain the concrete ``QColor`` for the current theme.
    """
    name: str
    color_index: int
    type_id: int
    python_type: Optional[Type] = field(default=None, compare=False, hash=False)

    # Inheritance: ID of the parent type (e.g., Int inherits from Number)
    base_type_id: int = field(default=-1, compare=False, hash=False)

    # Factory for creating default values (safe for mutable types like lists)
    default_factory: Callable[[], Any] = field(default=lambda: None, compare=False, hash=False)

    # Logic to validate data before processing
    validator: ValidatorFunc = field(default=lambda x: True, compare=False, hash=False)

    # UI String formatter
    formatter: Callable[[Any], str] = field(default=str, compare=False, hash=False)

    def can_connect_from(self, other: 'PortType') -> bool:
        """
        Helper that asks the Registry: "Can 'other' connect to ME?"
        Used by NodeCanvas validation.
        """
        is_valid, _ = PortRegistry.get_converter(other, self)
        return is_valid

    def cast_value(self, value: Any, source_type: 'PortType') -> Any:
        """
        Runtime helper to convert a value from source_type to this type.
        """
        _, converter = PortRegistry.get_converter(source_type, self)
        if converter:
            return converter(value)
        return value


def _enum_to_int(value: Any) -> int:
    """An Enum's value, when it *is* an int.

    Used to return ``0`` for everything else -- a string-valued Enum, a
    plain string, ``None`` -- which is a legal-looking answer to a
    question that has none.  A downstream node cannot tell that ``0``
    from a real zero, so the refusal has to be louder than the value.
    """
    if isinstance(value, Enum) and isinstance(value.value, int):
        return value.value
    if isinstance(value, int):
        return value
    kind = (f"{type(value).__name__} value {value.value!r}"
            if isinstance(value, Enum) else type(value).__name__)
    raise ValueError(f"Enum -> Int needs an int-valued member, got {kind}")


def _string_to_color(text: str) -> QColor:
    """``QColor(text)`` if Qt recognises the name, else a refusal.

    ``QColor`` answers an unrecognised string with an *invalid* colour
    rather than an exception, and an invalid QColor paints black.  A
    filesystem path arriving on a colour port would have gone all the
    way to the canvas as black with nothing said.
    """
    colour = QColor(text)
    if not colour.isValid():
        raise ValueError(
            f"String -> Color: {text!r} is not a colour Qt recognises "
            f"(expected '#rrggbb', 'rgb(...)' or an SVG colour name)")
    return colour


def _sequence_to_color(values) -> QColor:
    """Three or four 0-255 channel values, checked before Qt sees them.

    ``QColor(*seq[:4])`` accepts a surprising range of wrong input --
    booleans, floats that truncate, two-element sequences that pick the
    wrong overload -- so the shape is checked here where the message can
    name the wire.
    """
    items = list(values)[:4]
    if len(items) not in (3, 4):
        raise ValueError(
            f"a Color needs 3 (rgb) or 4 (rgba) channels, got {len(items)}")
    for item in items:
        if isinstance(item, bool) or not isinstance(item, int):
            raise ValueError(
                f"a Color needs int channels, got {type(item).__name__}")
        if not 0 <= item <= 255:
            raise ValueError(f"a Color channel is outside 0-255: {item}")
    return QColor(*items)


def _filepath_to_bytes(path: Path) -> bytes:
    """The file's contents, or a refusal -- never an empty stand-in.

    This used to answer a missing file with ``b""``, which is
    indistinguishable from an empty file that really exists.  A node
    reading zero bytes then does whatever it does with empty input, and
    the actual fault -- a path that is not there -- is never reported.

    The cost is unchanged and real: the whole file is read on every
    evaluation, because a cast has nowhere to cache and no way to know
    the file did not change underneath it.
    """
    if not path.is_file():
        raise FileNotFoundError(f"FilePath -> Bytes: no file at {path}")
    return path.read_bytes()


def _ordered(values):
    """A set's members in a *stable* order.

    Set iteration order is not an ordering anyone chose, and for strings
    it varies between processes with the hash seed -- so a graph that
    converts a set to a list could hand its downstream a different
    sequence on every launch, with nothing in the graph having changed.

    Sorting is the only thing that makes it reproducible, and it works
    only when the members are mutually comparable.  A mixed set falls
    back to iteration order, because refusing a legal value to enforce
    tidiness would be worse than the disorder.
    """
    try:
        return sorted(values)
    except TypeError:
        return list(values)


def _json_to_list(text: str):
    """The decoded payload, when it is a JSON array -- or a refusal.

    This used to answer a JSON *object* with ``list(parsed.items())``,
    and anything else with whatever ``.items()`` raised on it.  Both
    were wrong in the same way.

    The pairs are the conversion ``Dict -> List`` deliberately refuses
    to make: iterating a dict gives keys, ``.items()`` gives 2-tuples,
    and no downstream node can know which it is getting, so that rule
    passes the dict through raw rather than choose.  Going through JSON
    is not a licence to choose either.

    A scalar (``5``, ``true``, ``null``) is valid JSON, so the port's
    validator accepts it and the wire connects -- and then ``.items()``
    raised an ``AttributeError`` naming ``int``, which says nothing
    about the graph.  A payload that is not a sequence has no List in
    it; saying so, and naming what arrived instead, is the only honest
    answer.
    """
    parsed = json.loads(text)
    if isinstance(parsed, list):
        return parsed
    raise TypeError(
        f"JSON -> List: the payload decodes to "
        f"{type(parsed).__name__}, not an array. Wire it to a Dict port, "
        f"or give the source a List port.")


def _dataframe_to_dict(df):
    """Column name -> a *list* of values, not a polars ``Series``.

    ``DataFrame.to_dict()`` keeps each column as a ``Series``, which is
    a Dict in shape only: the one thing a Dict port promises is that
    what comes out of it is plain Python, and the very next hop proves
    it is not -- ``Dict -> JSON`` is ``json.dumps``, and that raises
    ``Object of type Series is not JSON serializable``.

    ``as_series=False`` is the whole fix.  The cost is that the columns
    are copied out of Arrow into Python lists, which is what any
    consumer of a Dict was going to force anyway.
    """
    return df.to_dict(as_series=False)


def _ndarray_to_dataframe(arr):
    """A frame with one column per array column -- for arrays that have them.

    A table is two-dimensional and an ndarray need not be, so the three
    shapes that map onto one are handled and the rest are refused:

    * 0-d -- the scalar, as a 1x1 frame.  It used to reach ``len()`` on
      an unsized object.
    * 1-d -- one column, ``col_0``.
    * 2-d -- one column per column.

    Anything higher used to fall into the 1-d branch, because the test
    was ``ndim == 2`` with an ``else``.  A (2, 2, 2) array came out as
    a 2x1 frame whose single column held nested lists: a table that
    renders, that can be scrolled, and that is not the data.  A cast
    that silently reshapes is worse than one that stops, because
    nothing downstream can tell it happened.
    """
    import polars as pl

    if arr.ndim == 0:
        return pl.DataFrame({"col_0": [arr.item()]})
    if arr.ndim == 1:
        return pl.DataFrame({"col_0": arr})
    if arr.ndim == 2:
        return pl.DataFrame(
            {f"col_{i}": arr[:, i] for i in range(arr.shape[1])})
    raise ValueError(
        f"NdArray -> DataFrame: a {arr.ndim}-dimensional array of shape "
        f"{arr.shape} has no columns. Reshape or slice it in the node.")


#: Port types whose values cannot be pickled, so a converter producing
#: one must not run for a node that computes in a subprocess.
_UNPICKLABLE_TYPES = frozenset({"qimage", "qpixmap"})

#: Port types whose values may only be touched on the GUI thread.  A
#: ``QPixmap`` is the whole list: Qt's own documentation restricts it to
#: the main thread, and a worker that so much as reads its size is in
#: undefined behaviour rather than in an error.
_MAIN_THREAD_ONLY_TYPES = frozenset({"qpixmap"})

#: Where the value is going, from the node that asked for it.
COMPUTE_MAIN = "main"
COMPUTE_THREAD = "thread"
COMPUTE_PROCESS = "process"


def _refuse_for_context(target_type: "PortType", context: str) -> Optional[str]:
    """Why *target_type* cannot be produced for *context*, or ``None``.

    Only consulted when a converter would actually run.  A value the
    author wired directly is their arrangement and Weave already reports
    what goes wrong with it -- an unpicklable input is refused at
    dispatch with the node named.  A value the *cast table* introduces is
    different: the graph says QImage, the node computes in a worker, and
    nothing in front of the author says the engine turned it into
    something that cannot go there.
    """
    name = target_type.name.lower()
    if context == COMPUTE_PROCESS and name in _UNPICKLABLE_TYPES:
        return (f"a {target_type.name} cannot be pickled, and this node "
                f"computes in a subprocess")
    if context == COMPUTE_THREAD and name in _MAIN_THREAD_ONLY_TYPES:
        return (f"a {target_type.name} may only be used on the GUI "
                f"thread, and this node computes in a worker thread")
    return None


class PortCastError(TypeError):
    """A registered converter raised while a value crossed a wire.

    Wrapping rather than propagating is the whole point: the original
    exception says ``invalid literal for int()`` and nothing about which
    of a graph's several hundred wires produced it.  ``__cause__`` keeps
    the original for anyone who wants it.
    """


#: Whether ``_gather_inputs`` converts values as they arrive.
#:
#: **On.**  For most of Weave's life it was not: the cast table answered
#: only *"may these two ports connect?"* because ``PortType.cast_value()``
#: had no callers, so a value crossed a wire between two different types
#: untouched and the conversion the table promised never happened.
#:
#: ``docs/PORT_CASTING_AUDIT.md`` is the rule-by-rule audit that
#: preceded turning it on, and the measured diff that justified it: of
#: the 13 wires in the shipped library whose value changes, every one is
#: a widening (Bool -> Float, Int -> Float), a path rendered as text, a
#: string read as a path, or a scalar wrapped in an array -- and two of
#: them fix real defects, including the crash when a Folder node was
#: wired to a Silk ToolBox.
#:
#: ``WEAVE_PORT_CASTS=0`` turns it back off for a session, which is how
#: a graph that behaves unexpectedly gets bisected against the change.
_CASTS_ENABLED: bool = os.environ.get("WEAVE_PORT_CASTS", "1") != "0"


def port_casts_enabled() -> bool:
    """Whether the engine converts values at the gather site."""
    return _CASTS_ENABLED


def set_port_casts_enabled(enabled: bool) -> bool:
    """Turn gather-site casting on or off; returns the previous setting.

    Process-wide and immediate: it is read per value, not captured, so a
    graph can be evaluated both ways without a restart.
    """
    global _CASTS_ENABLED
    previous, _CASTS_ENABLED = _CASTS_ENABLED, bool(enabled)
    return previous


def convert_for_port(value: Any,
                     source_type: Optional[PortType],
                     target_type: Optional[PortType],
                     context: str = COMPUTE_MAIN) -> Any:
    """*value*, as **target_type** wants it, or unchanged.

    The value is returned untouched when casting is off, when either type
    is unknown, when the pair has no registered converter (identity, an
    inheritance upcast, a Generic target and the eleven class-B rules all
    resolve to ``None``), and -- deliberately -- when it is ``None``.

    ``None`` is skipped because the gather site overloads it: it is what
    an unconnected port delivers, what a disabled upstream propagates,
    what a failed widget read leaves behind, and only sometimes a real
    value.  ``_gather_inputs`` already reads it as absence one branch
    later, so converting it here would fabricate a value for a port that
    has none -- 26 of the 77 rules do exactly that when handed ``None``
    (``'None'``, ``QColor()``, an empty DataFrame) and the other 51
    raise, which would turn every unwired typed port into an ERROR.
    """
    if value is None or not _CASTS_ENABLED:
        return value
    if source_type is None or target_type is None:
        return value

    _, converter = PortRegistry.get_converter(source_type, target_type)
    if converter is None:
        return value

    reason = _refuse_for_context(target_type, context)
    if reason is not None:
        raise PortCastError(
            f"{source_type.name} -> {target_type.name}: {reason}. "
            f"Convert it in the node, or give the port the source type.")

    try:
        return converter(value)
    except Exception as exc:
        # Several converters name the pair themselves, because
        # ``PortType.cast_value`` calls them with no wrapping at all.
        # Repeating it here would read "String -> Color: ValueError:
        # String -> Color: ...".
        pair = f"{source_type.name} -> {target_type.name}"
        detail = f"{type(exc).__name__}: {exc}"
        raise PortCastError(
            detail if pair in str(exc) else f"{pair}: {detail}"
        ) from exc


def coerce_path_list(value: Any) -> list:
    """Whatever arrived on a ``dirpath_list`` port, as a list of
    non-empty strings.

    The ``dirpath`` -> ``dirpath_list`` cast handles the case this was
    originally written for.  It used to be checked when the *wire* was
    drawn and never applied to the value, so a single Folder node
    delivered a bare ``Path`` to a list-typed port and iterating it tore
    the path into characters; since casting moved to the gather site
    that wire arrives already wrapped.

    Three cases the cast still cannot reach keep this necessary:

    * **a widget value.**  An unconnected port falls back to its own
      widget, and that branch of ``_gather_inputs`` converts nothing --
      there is no source type to convert from.
    * **an identical pair.**  ``dirpath_list`` -> ``dirpath_list`` is
      identity, so an upstream emitting ``[Path, Path]`` is handed over
      untouched and still needs the elements turned into strings.
    * **``WEAVE_PORT_CASTS=0``**, where nothing is converted at all.

    So it stays what it always was -- accept one path, a sequence of
    paths, or nothing, and return the list shape the port promised --
    and it is idempotent, so a value the cast already wrapped loses
    nothing by passing through again.
    """
    if value is None:
        return []
    if isinstance(value, (str, bytes, Path)):
        text = value.decode() if isinstance(value, bytes) else str(value)
        return [text.strip()] if text.strip() else []
    try:
        items = list(value)
    except TypeError:
        items = [value]          # anything else atomic
    return [str(p).strip() for p in items if str(p).strip()]


class PortRegistry:
    """
    Central Manager for PortTypes.

    Colour resolution
    -----------------
    Port types store a ``color_index`` that points into the active theme's
    ``trace_color_palette``.  Use ``resolve_color(index)`` to obtain a
    ``QColor`` at render-time so that trace and port colours follow the
    current theme automatically.

    Persistence (Custom Types)
    --------------------------
    Custom types (type_id >= 200) are tracked in memory during runtime.
    Use :meth:`load_persistence` on startup and :meth:`save_persistence`
    on shutdown to ensure deterministic IDs/colors across application restarts.
    """

    _by_name: ClassVar[Dict[str, PortType]] = {}
    _by_id: ClassVar[Dict[int, PortType]] = {}
    _cast_registry: ClassVar[Dict[Tuple[int, int], Optional[ConverterFunc]]] = {}
    _next_id: ClassVar[int] = 200  # Auto IDs start above built-in range (0-199)

    # Auto-incrementing colour-palette index for custom types.
    # The default palette has 256 entries (indices 0-255).
    # Custom types that do not specify an explicit index get 256+.
    _next_color_index: ClassVar[int] = 96

    # ==========================================================================
    # PERSISTENCE STATE FOR CUSTOM TYPES (ID >= 200)
    # ==========================================================================

    _persistence_data: ClassVar[Dict[str, Dict]] = {}
    _state_file: ClassVar[Union[str, Path]] = "port_registry_state.json"

    @classmethod
    def load_persistence(cls, filepath: Union[str, Path] | None = None) -> None:
        """Load custom type ID/color mappings from a JSON state file.

        Automatically synchronizes internal counters (_next_id, _next_color_index)
        to be strictly greater than any loaded values, preventing in-session collisions.

        Args:
            filepath: Path to the persistence JSON file. Defaults to class-level _state_file.
        """
        path = Path(filepath or cls._state_file)

        # Graceful skip on first run / missing file
        if not path.exists():
            log.debug("Port registry state file not found. Starting with fresh counters.")
            return

        try:
            with open(path, 'r', encoding='utf-8') as f:
                raw = json.load(f)

            # Structural validation before applying
            if not isinstance(raw, dict):
                raise TypeError("State file must contain a JSON object")

            cls._persistence_data = raw

            # Safely compute next available counters
            max_id = max((meta['type_id'] for meta in cls._persistence_data.values()), default=199)
            max_color = max((meta['color_index'] for meta in cls._persistence_data.values()), default=255)

            cls._next_id = max_id + 1
            cls._next_color_index = max_color + 1
            log.info("Loaded port registry state: %d custom types persisted.", len(cls._persistence_data))

        except (json.JSONDecodeError, KeyError, TypeError, UnicodeDecodeError) as e:
            # Fallback: discard corrupted data, reset to clean defaults
            log.warning("Port registry state file is invalid or malformed (%s). Resetting to fresh state.", e)
            cls._persistence_data = {}

        except OSError as e:
            # Handles permission denied, read-only FS, locked files, etc.
            log.error("Failed to read port registry state file (%s). Running without persistence.", e)
            cls._persistence_data = {}

    @classmethod
    def save_persistence(cls, filepath: Union[str, Path] | None = None) -> None:
        """Save mappings using atomic writes to prevent corruption on crash.

        Call this during application shutdown or after batch registrations
        to persist deterministic assignments across restarts.

        Args:
            filepath: Destination path for the JSON state file.
        """
        path = Path(filepath or cls._state_file)
        try:
            tmp_path = path.with_suffix('.tmp')
            with open(tmp_path, 'w', encoding='utf-8') as f:
                json.dump(cls._persistence_data, f, indent=2)
            # Atomic rename (POSIX & Windows safe)
            tmp_path.replace(path)
        except OSError as e:
            log.error("Failed to save port registry state (%s). Changes will not persist across restarts.", e)

    @classmethod
    def next_type_id(cls) -> int:
        """Return the next available type_id and increment the counter."""
        tid = cls._next_id
        cls._next_id += 1
        return tid

    @classmethod
    def next_color_index(cls) -> int:
        """Return the next available ``color_index``, wrapped into the
        valid palette range ``[0, 255]``.

        The internal counter keeps growing monotonically so we still get
        a deterministic walk through the palette across many custom
        registrations; only the *returned* value is wrapped via modulo.
        Duplicate colour usage between built-in and custom types is
        permitted by design.
        """
        idx = cls._next_color_index % 256
        cls._next_color_index += 1
        return idx

    # ------------------------------------------------------------------
    # Colour resolution  (index -> QColor via the active theme palette)
    # ------------------------------------------------------------------

    @classmethod
    def resolve_color(cls, color_index: int) -> QColor:
        """
        Look up a ``QColor`` from the current theme's ``trace_color_palette``.

        Falls back to a neutral gray when the StyleManager is not yet
        available (e.g. during early import) or the index is out of range.
        """
        try:
            from weave.themes.styles import StyleManager, StyleCategory
            palette = StyleManager.instance().get(
                StyleCategory.TRACE, 'trace_color_palette'
            )
            if palette and 0 <= color_index < len(palette):
                c = palette[color_index]
                # Copy: the palette is now shared from the StyleManager cache,
                # so hand back an owned QColor the caller may safely mutate.
                return QColor(c) if isinstance(c, QColor) else QColor(*c)
            log.debug(
                "resolve_color(%d): palette unavailable or index out of range "
                "(palette_len=%s) — falling back to neutral gray",
                color_index, len(palette) if palette else None,
            )
        except Exception as e:
            log.debug("resolve_color(%d) failed (%s: %s) — falling back to neutral gray",
                      color_index, type(e).__name__, e)
        # Hard fallback - neutral gray
        return QColor(128, 128, 128, 255)

    @classmethod
    def register(cls,
                 name: str,
                 color_index: Optional[int] = None,
                 type_id: Optional[int] = None,
                 python_type: Optional[Type] = None,
                 base_type_id: int = -1,
                 default: Any = None,
                 validator: Optional[ValidatorFunc] = None,
                 formatter: Optional[Callable[[Any], str]] = None,
                 casts_to: Optional[Dict[Union[int, str], ConverterFunc]] = None) -> PortType:
        """Register a port type.

        Idempotent on ``name``: if a port type with the same
        (case-insensitive) name is already registered, the existing
        :class:`PortType` is returned and all other arguments are
        ignored.  This makes the function safe to call from modules
        that may be re-imported (plugin reload, test runners, hot
        module replacement, etc.) without raising ``ValueError``.

        ``color_index`` is wrapped into the valid palette range
        ``[0, 255]`` via modulo, so an out-of-range value such as 300
        silently becomes 44.  Duplicate colour usage across different
        port types is permitted by design.

        Custom types (type_id >= 200) automatically track their assigned
        ID and color_index in memory. Call :meth:`save_persistence` to
        write them to disk for deterministic cross-session behavior.
        """
        lower_name = name.lower()

        # Idempotent re-registration: if the name is already known,
        # return the existing entry and skip everything else. This
        # prevents ValueError on re-imports / plugin reloads.
        existing = cls._by_name.get(lower_name)
        if existing is not None:
            log.debug(
                "Port type '%s' already registered (type_id=%d) — "
                "returning existing instance",
                existing.name, existing.type_id,
            )
            return existing

        # ==========================================================================
        # PERSISTENCE-AWARE AUTO-ASSIGNMENT
        # ==========================================================================

        meta = cls._persistence_data.get(lower_name)
        if meta:
            # Reuse previously assigned ID and color for deterministic behavior
            type_id = meta['type_id']
            color_index = meta['color_index']
        else:
            # Auto-assign ID if not provided
            if type_id is None:
                type_id = cls.next_type_id()

            # Auto-assign colour index if not provided; otherwise wrap any
            # caller-supplied value into the valid palette range so that
            # resolve_color() can always find a slot.
            if color_index is None:
                color_index = cls.next_color_index()
            else:
                wrapped = color_index % 256
                if wrapped != color_index:
                    log.debug("Port '%s': color_index %d wrapped to %d",
                              name, color_index, wrapped)
                color_index = wrapped

        # type_id collision is still a real error (the name guard is
        # handled above by the idempotency short-circuit).
        if type_id in cls._by_id:
            existing_name = cls._by_id[type_id].name
            log.error(
                "Cannot register port '%s': type_id %d already taken by '%s'",
                name, type_id, existing_name,
            )
            raise ValueError(f"type_id {type_id} already registered to '{existing_name}'")

        # Determine default factory
        fact = default if callable(default) else (lambda: default)

        new_type = PortType(
            name=name,
            color_index=color_index,
            type_id=type_id,
            python_type=python_type,
            base_type_id=base_type_id,
            default_factory=fact,
            validator=validator or (lambda x: True),
            formatter=formatter or str
        )

        cls._by_name[lower_name] = new_type
        cls._by_id[type_id] = new_type

        log.debug(
            "Registered port type '%s' (type_id=%d, color_index=%d, base_type_id=%d)",
            name, type_id, color_index, base_type_id,
        )

        # Register explicit casts
        if casts_to:
            for target, converter in casts_to.items():
                target_id = cls._resolve_target_id(target)
                if target_id != -1:
                    cls._cast_registry[(type_id, target_id)] = converter
                else:
                    log.warning(
                        "Port '%s': cast target %r is not a known port "
                        "type — cast skipped",
                        name, target,
                    )

        # ==========================================================================
        # PERSIST CUSTOM TYPES (ID >= 200)
        # ==========================================================================

        if type_id >= 200:
            cls._persistence_data[lower_name] = {
                'type_id': type_id,
                'color_index': color_index
            }

        return new_type

    @classmethod
    def get(cls, name_or_id: Union[str, int]) -> PortType:
        """Retrieve a PortType by name (string) or ID (int). Returns 'Generic' if not found."""
        if isinstance(name_or_id, int):
            return cls._by_id.get(name_or_id, cls._by_name.get('generic'))

        name = str(name_or_id).lower()
        return cls._by_name.get(name, cls._by_name.get('generic'))

    @classmethod
    def get_converter(cls, source: PortType, target: PortType) -> Tuple[bool, Optional[ConverterFunc]]:
        """
        O(1) Check for compatibility.
        Returns: (is_compatible, converter_function)
        """
        if source is None or target is None: return False, None

        # 1. Identity
        if source.type_id == target.type_id: return True, None

        # 2. Explicit Casts
        key = (source.type_id, target.type_id)
        if key in cls._cast_registry: return True, cls._cast_registry[key]

        # 3. Inheritance (Upcasting)
        if source.base_type_id == target.type_id: return True, None

        # 4. Generic Handling
        if target.name.lower() == "generic": return True, None

        return False, None

    @classmethod
    def _resolve_target_id(cls, target: Union[int, str]) -> int:
        if isinstance(target, int): return target
        if isinstance(target, str):
            t = cls._by_name.get(target.lower())
            return t.type_id if t else -1
        return -1


# ============================================================================
# BUILT-IN TYPE ID MAP
# ============================================================================
#
#  PRIMITIVES
#    0  = Generic           (accepts everything - the universal fallback)
#    1  = Dummy             (visual-only - minimised node summary ports)
#   10  = Number            (abstract numeric parent)
#   11  = Float
#   12  = Int
#   20  = Bool
#   30  = String
#
#  COLLECTIONS
#   40  = Collection        (abstract parent for ordered/unordered containers)
#   41  = List
#   42  = Tuple
#   43  = Set
#   50  = Dict
#   51  = JSON              (serialized interchange - wraps dict/list)
#
#  BINARY / RAW
#   60  = Bytes
#
#  FLOW CONTROL
#   70  = Exec              (execution trigger - carries no data)
#
#  ARRAYS / DATAFRAMES
#   80  = NdArray           (numpy - optional)
#   81  = DataFrame         (polars - optional)
#
#  IMAGE
#  100  = Image             (abstract parent for all image types)
#  101  = QImage            (PySide6 QImage)
#  102  = QPixmap           (PySide6 QPixmap)
#  103  = PILImage          (Pillow - optional)
#
#  UTILITIES
#  110  = DateTime
#  115  = Color             (QColor)
#
#  120  = PathBase          (abstract parent for paths)
#  121  = FilePath          (specific to files)
#  122  = DirPath           (specific to directories)

#  130  = Enum              (enum selection / choice)
#  140  = Regex             (re.Pattern)
#  145  = Error             (exception / result wrapper)
#
#
#  CUSTOM
#  200+ = Reserved for user-registered custom types
#
# ============================================================================
#
# BUILT-IN COLOUR INDEX MAP  (into trace_color_palette)
# ============================================================================
#
#  See color_index_mapping.md for the full reference table with
#  target colours, matched palette entries, and distance metrics.
#
#   Palette
#   Index   Port Type       Palette Colour
#   ------  ---------       -----------------------
#      9    Generic         [135, 135, 135, 255]
#      8    Dummy           [120, 120, 120, 255]
#      7    Number          [105, 105, 105, 255]
#    125    Int             [  0, 255, 127, 255]
#    166    Float           [  0, 127, 255, 255]
#     24    Bool            [255,  76,  76, 255]
#     59    String          [255, 191,   0, 255]
#    221    Collection      [156,  89, 178, 255]
#    207    List            [165,  76, 255, 255]
#    204    Tuple           [113,  59, 222, 255]
#    186    Set             [ 89,  89, 178, 255]
#    139    Dict            [ 54, 217, 190, 255]
#    140    JSON            [ 59, 222, 195, 255]
#    185    Bytes           [ 59,  86, 222, 255]
#     17    Exec            [255, 255, 255, 255]
#     89    NdArray         [127, 255,   0, 255]
#     36    DataFrame       [222, 113,  59, 255]
#    223    Image           [190,  54, 217, 255]
#    222    QImage          [195,  59, 222, 255]
#    217    QPixmap         [210,  76, 255, 255]
#    240    PILImage        [217,  54, 163, 255]
#     58    DateTime        [255, 210,  76, 255]
#    237    Color           [255,  76, 210, 255]
#     53    PathBase        [200, 160, 100, 255]
#     55    FilePath        [161, 127,  50, 255]
#     52    DirPath         [216, 189, 162, 255]
#     64    Enum            [217, 190,  54, 255]
#     35    Regex           [255, 121,  76, 255]
#     23    Error           [255,   0,   0, 255]
#
#   256+   Reserved for user-registered custom types
#
# ============================================================================


#: A cast rule whose job is **connectability only**: the pair is legal,
#: and the value crosses the wire unchanged.
#:
#: ``get_converter`` reports ``(True, None)`` for these -- the same answer
#: it already gives for identity, for an inheritance upcast and for a
#: Generic target -- and ``cast_value`` passes the value through. So a
#: rule written this way permits the wire without claiming to transform
#: what travels on it.
#:
#: Thirteen rules use it, and they fall into three groups (the audit is
#: in ``docs/PORT_CASTING_AUDIT.md``):
#:
#: * seven that were ``str()`` of a structured value -- a *repr*, which
#:   duplicates ``PortType.formatter`` into the data path. ``Dict -> JSON``
#:   is the real serialization and stays a conversion;
#: * two that *expand* where every other rule wraps: ``String -> List``
#:   yields characters and ``DirPath -> List`` yields folder contents
#:   (and touches the filesystem to do it);
#: * three where a Dict has no single right answer: ``Dict -> Set``
#:   keeps the keys and discards the values, and ``Dict -> List`` /
#:   ``Dict -> Tuple`` had to choose between dropping the values and
#:   silently changing what iterating the value yields.
#:
#: None of these is what a downstream node asking for a list, a set or a
#: string is asking for, so the honest answer is to permit the connection
#: and hand over the value as it is.
_PASS_THROUGH = None


def setup_default_ports():
    """Register all built-in port types. Called once on import."""

    _reg = PortRegistry.register
    _cast = PortRegistry._cast_registry

    # ========================================================================
    # PRIMITIVES
    # ========================================================================

    GENERIC = _reg(
        "Generic", color_index=9, type_id=0, python_type=object
    )

    # --- Dummy (visual-only port used by minimised node summary slots) ---
    DUMMY = _reg(
        "Dummy", color_index=8, type_id=1, python_type=None,
        base_type_id=-1
    )

    # --- Numeric ---
    NUMBER = _reg(
        "Number", color_index=7, type_id=10, python_type=object,
        base_type_id=0
    )

    FLOAT = _reg(
        "Float", color_index=166, type_id=11, python_type=float,
        base_type_id=10,
        default=0.0,
        formatter=lambda x: f"{float(x):.2f}"
    )

    INT = _reg(
        "Int", color_index=125, type_id=12, python_type=int,
        base_type_id=10,
        default=0,
        casts_to={11: float}  # Int -> Float
    )

    # --- Boolean ---
    BOOL = _reg(
        "Bool", color_index=24, type_id=20, python_type=bool,
        default=False,
        casts_to={
            12: int,    # Bool -> Int  (True=1)
            11: float,  # Bool -> Float (True=1.0)
            30: str,    # Bool -> String ("True"/"False")
        }
    )

    # --- String ---
    STRING = _reg(
        "String", color_index=59, type_id=30, python_type=str,
        default="",
        casts_to={
            # Characters, not a wrapped string -- and both pairs are live
            # in the shipped library, so converting would silently change
            # a working wire.
            41: _PASS_THROUGH,        # String -> List
            42: _PASS_THROUGH,        # String -> Tuple
            #120: lambda s: Path(s),   # String -> PathBase
            #121: lambda s: Path(s),   # String -> FilePath
            #122: lambda s: Path(s),   # String -> DirPath
        }
    )

    # ========================================================================
    # COLLECTIONS
    # ========================================================================

    COLLECTION = _reg(
        "Collection", color_index=221, type_id=40, python_type=object,
        base_type_id=0,
        formatter=lambda x: f"Collection({len(x)} items)" if hasattr(x, '__len__') else str(x)
    )

    LIST = _reg(
        "List", color_index=207, type_id=41, python_type=list,
        base_type_id=40,
        default=list,
        formatter=lambda x: f"List[{len(x)}]",
        casts_to={
            42: tuple,                # List -> Tuple
            43: set,                  # List -> Set
            30: _PASS_THROUGH,        # List -> String (was repr)
            51: lambda x: json.dumps(x, default=str),  # List -> JSON
        }
    )

    TUPLE = _reg(
        "Tuple", color_index=204, type_id=42, python_type=tuple,
        base_type_id=40,
        default=tuple,
        formatter=lambda x: f"Tuple({len(x)})",
        casts_to={
            41: list,                 # Tuple -> List
            43: set,                  # Tuple -> Set
            30: _PASS_THROUGH,        # Tuple -> String (was repr)
        }
    )

    SET = _reg(
        "Set", color_index=186, type_id=43, python_type=set,
        base_type_id=40,
        default=set,
        formatter=lambda x: f"Set{{{len(x)}}}",
        casts_to={
            41: _ordered,                    # Set -> List
            42: lambda x: tuple(_ordered(x)),  # Set -> Tuple
            # repr, and in non-deterministic order.
            30: _PASS_THROUGH,       # Set -> String
        }
    )

    # --- Dict ---
    DICT = _reg(
        "Dict", color_index=139, type_id=50, python_type=dict,
        default=dict,
        formatter=lambda x: f"Dict{{{len(x)} keys}}",
        casts_to={
            # No unambiguous answer, so no conversion. ``items()`` is
            # lossless but silently changes what iteration yields -- a
            # node doing ``for x in value`` gets keys today and (k, v)
            # pairs after -- and ``keys()`` drops every value, which is
            # what demoted Dict -> Set. JSON is the one conversion out
            # of a Dict that means a single thing.
            41: _PASS_THROUGH,                # Dict -> List
            42: _PASS_THROUGH,                # Dict -> Tuple
            43: _PASS_THROUGH,                # Dict -> Set (dropped values)
            30: _PASS_THROUGH,                # Dict -> String (was repr)
            51: lambda d: json.dumps(d, default=str),  # Dict -> JSON
        }
    )

    # --- JSON (serialized interchange string - wraps dict/list) ---
    JSON = _reg(
        "JSON", color_index=140, type_id=51, python_type=str,
        default=lambda: "{}",
        validator=lambda x: _is_valid_json(x),
        formatter=lambda x: f"JSON({len(x)} chars)" if isinstance(x, str) else str(x),
        casts_to={
            50: lambda j: json.loads(j),      # JSON -> Dict
            41: _json_to_list,               # JSON -> List (arrays only)
            30: lambda j: j,                   # JSON -> String (identity)
        }
    )

    # ========================================================================
    # BINARY / RAW
    # ========================================================================

    BYTES = _reg(
        "Bytes", color_index=185, type_id=60, python_type=bytes,
        default=bytes,
        formatter=lambda x: f"Bytes({len(x)})",
        casts_to={
            30: lambda b: b.decode('utf-8', errors='replace'),  # Bytes -> String
            41: lambda b: list(b),                                # Bytes -> List[int]
        }
    )

    # ========================================================================
    # FLOW CONTROL
    # ========================================================================

    EXEC = _reg(
        "Exec", color_index=17, type_id=70, python_type=type(None),
        default=None,
        formatter=lambda x: "▶",
    )

    # ========================================================================
    # ARRAYS / DATAFRAMES (optional - guarded imports)
    # ========================================================================

    # --- Numpy NdArray ---
    try:
        import numpy as np
        NDARRAY = _reg(
            "NdArray", color_index=89, type_id=80, python_type=np.ndarray,
            default=lambda: np.empty(0),
            formatter=lambda x: f"NdArray{x.shape} {x.dtype}",
            casts_to={
                41: lambda x: x.tolist(),                                          # NdArray -> List
                42: lambda x: tuple(x.tolist()),                                   # NdArray -> Tuple
                #11: lambda x: float(x) if x.size == 1 else float(x.flat[0]),      # NdArray -> Float
                #12: lambda x: int(x) if x.size == 1 else int(x.flat[0]),          # NdArray -> Int
                # numpy's *truncated* repr -- lossy for anything large.
                30: _PASS_THROUGH,                                                 # NdArray -> String
            }
        )
        # Reverse casts into NdArray
        _cast[(41, 80)] = lambda x: np.array(x)    # List  -> NdArray
        _cast[(42, 80)] = lambda x: np.array(x)    # Tuple -> NdArray
        _cast[(11, 80)] = lambda x: np.array(x)    # Float -> NdArray
        _cast[(12, 80)] = lambda x: np.array(x)    # Int -> NdArray
    except ImportError:
        log.info("numpy not available — 'NdArray' port type will not be registered")

    # --- Polars DataFrame ---
    # Optional, like numpy above: without polars the DataFrame port
    # type and its nine casts simply do not exist, and
    # ``weave.plugins.polars`` -- the only suite that declares such a
    # port -- reports its own import failure loudly.
    try:
        import polars as pl
        DATAFRAME = _reg(
            "DataFrame", color_index=36, type_id=81, python_type=pl.DataFrame,
            default=lambda: pl.DataFrame(),
            formatter=lambda x: f"DataFrame({x.shape[0]}×{x.shape[1]})",
            casts_to={
                50: _dataframe_to_dict,                                            # DataFrame -> Dict
                41: lambda df: df.to_dicts(),                                      # DataFrame -> List[dict] (rows)
                51: lambda df: df.write_json(),                                    # DataFrame -> JSON
                # polars' box-drawing pretty-print. Nothing reads that as data.
                30: _PASS_THROUGH,                                                 # DataFrame -> String
            }
        )
        # Reverse casts into DataFrame
        _cast[(50, 81)] = lambda d: pl.DataFrame(d)                                # Dict -> DataFrame
        _cast[(41, 81)] = lambda lst: pl.DataFrame(lst) if lst else pl.DataFrame() # List[dict] -> DataFrame
        _cast[(51, 81)] = lambda j: pl.read_json(j.encode())                       # JSON -> DataFrame

        # NdArray <-> DataFrame (only if numpy is also available)
        if 80 in PortRegistry._by_id:
            _cast[(80, 81)] = _ndarray_to_dataframe                                 # NdArray -> DataFrame
            _cast[(81, 80)] = lambda df: df.to_numpy()
    except ImportError:
        log.info("polars not available — 'DataFrame' port type will not be registered")

    # ========================================================================
    # IMAGE TYPES
    # ========================================================================

    # --- Abstract Image Parent ---
    IMAGE = _reg(
        "Image", color_index=223, type_id=100, python_type=object,
        base_type_id=0,
        formatter=lambda x: "Image"
    )

    if HAS_QT:
        # --- QImage (PySide6) ---
        QIMAGE = _reg(
            "QImage", color_index=222, type_id=101, python_type=QImage,
            base_type_id=100,
            default=QImage,
            formatter=lambda x: f"QImage({x.width()}×{x.height()})" if isinstance(x, QImage) else str(x),
            casts_to={
                102: lambda img: QPixmap.fromImage(img),   # QImage -> QPixmap
                60: lambda img: _qimage_to_bytes(img),     # QImage -> Bytes
            }
        )

        # --- QPixmap (PySide6) ---
        QPIXMAP = _reg(
            "QPixmap", color_index=217, type_id=102, python_type=QPixmap,
            base_type_id=100,
            default=QPixmap,
            formatter=lambda x: f"QPixmap({x.width()}×{x.height()})" if isinstance(x, QPixmap) else str(x),
            casts_to={
                101: lambda px: px.toImage(),              # QPixmap -> QImage
                60: lambda px: _qimage_to_bytes(px.toImage()),
            }
        )

    # --- PIL Image (optional) ---
    try:
        from PIL import Image as PILImageLib
        PILIMAGE = _reg(
            "PILImage", color_index=240, type_id=103, python_type=PILImageLib.Image,
            base_type_id=100,
            default=lambda: PILImageLib.new('RGBA', (1, 1)),
            formatter=lambda x: f"PILImage({x.width}×{x.height} {x.mode})" if hasattr(x, 'mode') else str(x),
            casts_to={
                # A description of the image, which is the formatter's job.
                30: _PASS_THROUGH,   # PILImage -> String
            }
        )

        # PIL <-> QImage cross-casts
        if HAS_QT:
            _cast[(103, 101)] = lambda img: _pil_to_qimage(img)
            _cast[(101, 103)] = lambda img: _qimage_to_pil(img)

        # PIL <-> NdArray (if numpy available)
        if 80 in PortRegistry._by_id:
            import numpy as np
            _cast[(103, 80)] = lambda img: np.array(img)
            def _ndarray_to_pil(arr):
                """An 8-bit image, when the array already holds one.

                ``astype('uint8')`` is a silent truncation twice over:
                it drops the fractional part of a float array and wraps
                anything outside 0-255, so a 16-bit scan or a 0.0-1.0
                float image becomes noise that still looks like a
                picture.  The array is checked instead, and an array
                that needs rescaling is refused -- picking a scaling
                rule is the graph author's decision, not a cast's.
                """
                if arr.dtype != np.uint8:
                    low, high = (arr.min(), arr.max()) if arr.size else (0, 0)
                    if arr.dtype.kind == "f" or low < 0 or high > 255:
                        raise ValueError(
                            f"NdArray -> PILImage needs 8-bit data; got "
                            f"{arr.dtype} in range [{low}, {high}]. Rescale "
                            f"upstream -- the cast will not guess.")
                return PILImageLib.fromarray(arr.astype('uint8'))

            _cast[(80, 103)] = _ndarray_to_pil
    except ImportError:
        log.info("Pillow not available — 'PILImage' port type will not be registered")

    # ========================================================================
    # UTILITIES
    # ========================================================================

    # --- DateTime ---
    DATETIME = _reg(
        "DateTime", color_index=58, type_id=110, python_type=datetime,
        default=datetime.now,
        formatter=lambda x: x.strftime("%Y-%m-%d %H:%M:%S") if isinstance(x, datetime) else str(x),
        casts_to={
            30: lambda dt: dt.isoformat(),
            11: lambda dt: dt.timestamp(),
            12: lambda dt: int(dt.timestamp()),
        }
    )
    _cast[(30, 110)] = lambda s: datetime.fromisoformat(s)

    if HAS_QT:
        # --- Color (QColor) ---
        COLOR = _reg(
            "Color", color_index=237, type_id=115, python_type=QColor,
            default=lambda: QColor(255, 255, 255),
            formatter=lambda c: c.name() if isinstance(c, QColor) else str(c),
            casts_to={
                30: lambda c: c.name(),
                41: lambda c: [c.red(), c.green(), c.blue(), c.alpha()],
                42: lambda c: (c.red(), c.green(), c.blue(), c.alpha()),
                50: lambda c: {"r": c.red(), "g": c.green(), "b": c.blue(), "a": c.alpha()},
            }
        )
        _cast[(30, 115)] = _string_to_color        # String -> Color
        _cast[(41, 115)] = _sequence_to_color      # List   -> Color
        _cast[(42, 115)] = _sequence_to_color      # Tuple  -> Color

    # --- Base Path ---
    # Used for nodes that accept ANY path (files or folders, e.g., "Delete Path")
    PATH_BASE = _reg(
        "PathBase", color_index=53, type_id=120, python_type=Path,
        base_type_id=0,
        default=lambda: Path("."),
        formatter=lambda p: str(p),
        casts_to={
            30: lambda p: str(p),
        }
    )

    # --- File Path ---
    FILEPATH = _reg(
        "FilePath", color_index=55, type_id=121, python_type=Path,
        base_type_id=120, # Inherits from PathBase
        default=lambda: Path("file.txt"),
        validator=lambda p: not p.exists() or p.is_file(),
        formatter=lambda p: f"File({p.name})",
        casts_to={
            30: lambda p: str(p),
            60: _filepath_to_bytes,
        }
    )

    # --- Directory Path ---
    DIRPATH = _reg(
        "DirPath", color_index=52, type_id=122, python_type=Path,
        base_type_id=120, # Inherits from PathBase
        default=lambda: Path("."),
        validator=lambda p: not p.exists() or p.is_dir(),
        formatter=lambda p: f"Dir({p.name}/)",
        casts_to={
            30: lambda p: str(p),
            # Folder *contents*, not a wrapped path -- and filesystem I/O
            # on the gather path to produce them.
            41: _PASS_THROUGH,   # DirPath -> List
        }
    )

    # Global Reverse Casts for Paths
    _cast[(30, 120)] = lambda s: Path(s)
    _cast[(30, 121)] = lambda s: Path(s)
    _cast[(30, 122)] = lambda s: Path(s)

    # --- Enum / Choice ---
    ENUM = _reg(
        "Enum", color_index=64, type_id=130, python_type=Enum,
        default=None,
        formatter=lambda e: f"{e.name}={e.value}" if isinstance(e, Enum) else str(e),
        casts_to={
            30: lambda e: e.name if isinstance(e, Enum) else str(e),
            12: _enum_to_int,
        }
    )

    # --- Regex (compiled pattern) ---
    REGEX = _reg(
        "Regex", color_index=35, type_id=140, python_type=re.Pattern,
        default=lambda: re.compile(""),
        formatter=lambda r: f"re({r.pattern!r})" if isinstance(r, re.Pattern) else str(r),
        casts_to={
            30: lambda r: r.pattern,
        }
    )
    _cast[(30, 140)] = lambda s: re.compile(s)

    # --- Error / Result ---
    ERROR = _reg(
        "Error", color_index=23, type_id=145, python_type=Exception,
        default=None,
        formatter=lambda e: f"Error({type(e).__name__}: {e})" if isinstance(e, Exception) else str(e),
        casts_to={
            30: lambda e: f"{type(e).__name__}: {e}",
            20: lambda e: False,
        }
    )

    log.info(
        "PortRegistry initialised: %d port types, %d cast rules",
        len(PortRegistry._by_id), len(PortRegistry._cast_registry),
    )


# ============================================================================
# INTERNAL HELPERS (used by cast functions above)
# ============================================================================

def _is_valid_json(x: Any) -> bool:
    """Validator for JSON port type."""
    if not isinstance(x, str):
        return False
    try:
        json.loads(x)
        return True
    except (json.JSONDecodeError, TypeError):
        return False


def _qimage_to_bytes(img: QImage) -> bytes:
    """Convert QImage to raw PNG bytes."""
    from PySide6.QtCore import QBuffer, QIODevice
    buf = QBuffer()
    buf.open(QIODevice.WriteOnly)
    img.save(buf, "PNG")
    return bytes(buf.data())


def _pil_to_qimage(pil_img) -> QImage:
    """Convert PIL Image to QImage."""
    pil_img = pil_img.convert("RGBA")
    data = pil_img.tobytes("raw", "RGBA")
    return QImage(data, pil_img.width, pil_img.height, QImage.Format.Format_RGBA8888).copy()


def _qimage_to_pil(qimg: QImage):
    """Convert QImage to PIL Image."""
    from PIL import Image as PILImageLib
    qimg = qimg.convertToFormat(QImage.Format.Format_RGBA8888)
    width, height = qimg.width(), qimg.height()
    ptr = qimg.bits()
    return PILImageLib.frombytes("RGBA", (width, height), bytes(ptr))


# Run setup immediately on import so types exist
setup_default_ports()

# -*- coding: utf-8 -*-
"""
Weave: a modular framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Declarations a node definition is built from — no Qt, no engine.

A node's ports and its user-editable state are *data*: what exists, its
type, its default, its range.  How that data is shown (a ``QComboBox``
on the canvas today, something else in another front end tomorrow) is
the renderer's business, not the node's.  Everything here is a frozen
dataclass so a definition can be inspected, hashed, diffed and — in
time — handed across a language boundary without running any of it.

Three groups:

* **Ports** — :class:`Input`, :class:`Output`.
* **Controls** — named, user-facing state.  Value controls
  (:class:`Float`, :class:`Int`, :class:`Bool`, :class:`Choice`,
  :class:`Text`, :class:`Path`, :class:`Markdown`) are persisted and reach ``compute()`` through its
  ``inputs`` dict.  A value control whose name matches an
  :class:`Input` is that port's fallback while the port is unconnected
  (the ``BIDIRECTIONAL`` role); any other is node-local configuration
  (``INTERNAL``).  :class:`Display` and :class:`Progress` are read-only
  readouts written with ``ctx.display()``; :class:`Action` is a button.
* **Layout** — :class:`Separator`, :class:`Heading`: presentation only,
  never named, never persisted.
"""
from __future__ import annotations

from dataclasses import KW_ONLY, dataclass, field
from typing import Any, ClassVar, Dict, List, Optional, Sequence, Tuple, Union

__all__ = [
    "Input", "Output",
    "Control", "ValueControl",
    "Float", "Int", "Bool", "Choice", "Text", "Path", "PATH_MODES", "LIST_MODES", "Markdown", "Code", "Tree", "Table",
    "TextList",
    "Display", "DISPLAY_FORMATS", "Progress", "Action",
    "LayoutItem", "Separator", "Heading", "Dynamic",
    "Role",
]


class Role:
    """Binding role names, spelled as the canvas ``PortRole`` members.

    Plain strings rather than an import of ``PortRole``: that enum lives
    in the Qt widget layer, and the engine only ever compares
    ``role.name`` anyway.
    """
    INTERNAL = "INTERNAL"
    BIDIRECTIONAL = "BIDIRECTIONAL"
    DISPLAY = "DISPLAY"
    ACTION = "ACTION"


# ───────────────────────────── ports ──────────────────────────────────────

@dataclass(frozen=True)
class Input:
    """A graph input port."""
    name: str
    datatype: str = "any"
    description: str = ""


@dataclass(frozen=True)
class Output:
    """A graph output port."""
    name: str
    datatype: str = "any"
    description: str = ""


# ───────────────────────────── controls ───────────────────────────────────

ShowWhen = Optional[Tuple[str, Any]]


@dataclass(frozen=True)
class Control:
    """Base of every named, user-facing item.

    ``label`` is the row caption (without a trailing colon — front ends
    add their own punctuation); ``None`` gives a full-width row.

    ``show_when=("mode", "arange")`` shows the control only while the
    control ``mode`` holds ``"arange"``; a tuple of values matches any
    of them: ``("mode", ("a", "b"))``.
    """
    name: str
    label: Optional[str] = None
    _: KW_ONLY
    description: str = ""
    show_when: ShowWhen = None

    #: Value type handed to the binding layer (registry identifiers).
    datatype: ClassVar[str] = "any"
    #: Stable kind tag — what a renderer dispatches on.
    kind: ClassVar[str] = "control"
    #: Whether the value is saved with the graph and reaches ``compute()``.
    persisted: ClassVar[bool] = False

    def show_values(self) -> Tuple[Any, ...]:
        """The trigger values that show this control (``()`` if always shown)."""
        if self.show_when is None:
            return ()
        _trigger, values = self.show_when
        return tuple(values) if isinstance(values, (tuple, list, set, frozenset)) else (values,)

    @property
    def show_trigger(self) -> Optional[str]:
        return None if self.show_when is None else self.show_when[0]


@dataclass(frozen=True)
class ValueControl(Control):
    """A control holding persisted, user-edited state."""
    _: KW_ONLY
    #: Coalesce rapid edits: evaluation fires this many ms after the last one.
    debounce_ms: int = 0

    #: Value controls are persisted and reach ``compute()``.
    persisted: ClassVar[bool] = True

    def initial(self) -> Any:
        """The value a fresh node starts with."""
        return getattr(self, "default", None)


@dataclass(frozen=True)
class Float(ValueControl):
    """A floating-point number."""
    _: KW_ONLY
    default: float = 0.0
    minimum: float = -1e9
    maximum: float = 1e9
    decimals: int = 3
    step: float = 1.0
    suffix: str = ""

    datatype: ClassVar[str] = "float"
    kind: ClassVar[str] = "float"


@dataclass(frozen=True)
class Int(ValueControl):
    """An integer."""
    _: KW_ONLY
    default: int = 0
    minimum: int = -2_147_483_647
    maximum: int = 2_147_483_647
    step: int = 1
    suffix: str = ""

    datatype: ClassVar[str] = "int"
    kind: ClassVar[str] = "int"


@dataclass(frozen=True)
class Bool(ValueControl):
    """An on/off flag."""
    _: KW_ONLY
    default: bool = False
    text: str = ""

    datatype: ClassVar[str] = "bool"
    kind: ClassVar[str] = "bool"


OptionSpec = Union[str, Tuple[str, Any]]


@dataclass(frozen=True)
class Choice(ValueControl):
    """One value out of a fixed list.

    ``options`` entries are either a plain string (shown and stored as
    itself) or a ``(label, value)`` pair (``label`` shown, ``value``
    stored and handed to ``compute()``).
    """
    _: KW_ONLY
    options: Tuple[OptionSpec, ...] = ()
    default: Any = None

    datatype: ClassVar[str] = "string"
    kind: ClassVar[str] = "choice"

    def __post_init__(self) -> None:
        # Accept any iterable (a list is the natural thing to write) but
        # store a tuple, so the dataclass stays hashable and immutable.
        object.__setattr__(self, "options", tuple(
            tuple(o) if isinstance(o, list) else o for o in self.options))

    def pairs(self) -> Tuple[Tuple[str, Any], ...]:
        """``(label, value)`` for every option."""
        return tuple((o, o) if isinstance(o, str) else (str(o[0]), o[1])
                     for o in self.options)

    def values(self) -> Tuple[Any, ...]:
        return tuple(value for _label, value in self.pairs())

    def initial(self) -> Any:
        if self.default is not None:
            return self.default
        values = self.values()
        return values[0] if values else None


@dataclass(frozen=True)
class Text(ValueControl):
    """Free text: one line, or with ``multiline`` a box of several lines
    (Enter starts a new line; a ``QTextEdit`` in Qt).

    Debounced by default: a value that changes on every keystroke would
    otherwise schedule an evaluation per character.
    """
    _: KW_ONLY
    default: str = ""
    placeholder: str = ""
    debounce_ms: int = 300
    multiline: bool = False

    datatype: ClassVar[str] = "string"
    kind: ClassVar[str] = "text"


#: What a :class:`Path` picks (``weave_core::declaration::PATH_MODES``).
PATH_MODES = ("file", "folder", "save_file")

#: The dialog a :class:`TextList` also adds items through
#: (``weave_core::declaration::LIST_MODES``; ``""``: typed only).
LIST_MODES = ("file", "folder")


@dataclass(frozen=True)
class Path(ValueControl):
    """A file or folder path: a text field with a button that opens the
    system's file dialog.

    ``mode`` is what the dialog picks: ``"file"`` (an existing file),
    ``"folder"`` (an existing folder) or ``"save_file"`` (a file to
    write, which need not exist). ``filters`` narrow a file dialog, in
    Qt's form: ``("Images (*.png *.jpg)", "All files (*)")``. The value
    is the path as text (``""`` for none); the node checks it exists.

    ``history=N`` keeps the last *N* paths picked (newest first) in a
    dropdown on the field. A path joins it when it is picked in the
    dialog or from the dropdown, or when typing it is finished -- not on
    every keystroke. The list belongs to the node: it is saved with the
    graph, in the node's state as ``path_history`` (``{control: [paths]}``),
    not with the value. ``0`` (the default) keeps none.
    """
    _: KW_ONLY
    default: str = ""
    mode: str = "file"
    filters: Tuple[str, ...] = ()
    placeholder: str = ""
    debounce_ms: int = 300
    history: int = 0

    datatype: ClassVar[str] = "string"
    kind: ClassVar[str] = "path"

    def __post_init__(self) -> None:
        if self.mode not in PATH_MODES:
            raise ValueError(f"Path {self.name!r}: mode must be one of {', '.join(PATH_MODES)}, "
                             f"not {self.mode!r}")
        if not isinstance(self.history, int) or isinstance(self.history, bool) or self.history < 0:
            raise ValueError(f"Path {self.name!r}: history must be a count ≥ 0, not {self.history!r}")
        object.__setattr__(self, "filters", tuple(self.filters))


def history_keeps(controls: Any) -> Dict[str, int]:
    """Control → how many paths it keeps, for each Path with a history
    among *controls* (a ``name → Control`` mapping), in order."""
    return {name: c.history for name, c in controls.items()
            if isinstance(c, Path) and c.history}


def remember_path(history: Sequence[str], path: Any, keep: int) -> List[str]:
    """*history* with *path* in front (moved there if it was already in
    it), cut to *keep* entries. Blank paths are not remembered."""
    text = "" if path is None else str(path).strip()
    entries = [str(p) for p in history]
    if not text or keep <= 0:
        return entries[:max(keep, 0)]
    return ([text] + [p for p in entries if p != text])[:keep]


def histories_from_state(state: Any, keeps: Dict[str, int]) -> Dict[str, List[str]]:
    """The saved ``path_history`` of a node, per Path control with a
    history (*keeps*: control → how many it keeps).

    Reads both forms: ``{control: [paths]}``, and the plain list the
    hand-written Excel nodes saved, which goes to the node's first such
    control. Unknown controls and junk are dropped.
    """
    saved = state.get("path_history") if isinstance(state, dict) else None
    if isinstance(saved, (list, tuple)) and keeps:
        saved = {next(iter(keeps)): saved}
    if not isinstance(saved, dict):
        return {}
    out: Dict[str, List[str]] = {}
    for name, paths in saved.items():
        if name in keeps and isinstance(paths, (list, tuple)):
            out[name] = [str(p) for p in paths if isinstance(p, str) and p.strip()][:keeps[name]]
    return out


@dataclass(frozen=True)
class Markdown(ValueControl):
    """Markdown text, edited raw and shown rendered.

    The box shows the rendered text; clicking into it edits the Markdown
    source, and leaving it renders again. The value is the Markdown text.
    For a read-only Markdown readout, use ``Display(format="markdown")``.
    """
    _: KW_ONLY
    default: str = ""
    debounce_ms: int = 300

    datatype: ClassVar[str] = "string"
    kind: ClassVar[str] = "markdown"


@dataclass(frozen=True)
class Code(ValueControl):
    """Source code in an editor: a monospaced box with line numbers and,
    where the front end can, syntax highlighting for ``language``
    (``"python"``, ``"rust"``, ``"json"``, ...). The value is the text.
    For a read-only listing, use ``Display(format="code")``.
    """
    _: KW_ONLY
    default: str = ""
    language: str = "python"
    debounce_ms: int = 300

    datatype: ClassVar[str] = "string"
    kind: ClassVar[str] = "code"


#: A tree item as declared: ``"leaf"`` (shown and stored as itself),
#: ``(label, value)``, ``(label, value, children)`` or a dict with
#: ``label``, ``value`` and ``children``.
TreeItemSpec = Union[str, Tuple[Any, ...], dict]


def _tree_item(item: TreeItemSpec) -> Tuple[str, Any, tuple]:
    """*item* as ``(label, value, children)``, children likewise."""
    if isinstance(item, str):
        return (item, item, ())
    if isinstance(item, dict):
        label = str(item["label"])
        value = item.get("value", label)
        children = item.get("children") or ()
    else:
        label = str(item[0])
        value = item[1] if len(item) > 1 else label
        children = item[2] if len(item) > 2 else ()
    return (label, value, tuple(_tree_item(c) for c in children))


@dataclass(frozen=True)
class Tree(ValueControl):
    """A pick out of a tree of items.

    ``options`` are the top-level items; each is a string, a
    ``(label, value)`` pair or ``(label, value, children)``. Without
    ``checkable`` the value is the picked item's value (``None`` for
    none); with it every item has a tick box and the value is the list
    of ticked values (a parent ticks all its children).
    """
    _: KW_ONLY
    options: Tuple[TreeItemSpec, ...] = ()
    checkable: bool = False
    default: Any = None

    datatype: ClassVar[str] = "any"
    kind: ClassVar[str] = "tree"

    def __post_init__(self) -> None:
        object.__setattr__(self, "options", tuple(_tree_item(o) for o in self.options))

    def initial(self) -> Any:
        if self.default is None and self.checkable:
            return []
        return list(self.default) if isinstance(self.default, tuple) else self.default


@dataclass(frozen=True)
class Table(ValueControl):
    """Rows of values under named ``columns``: a list of rows, each a list
    with one value per column (numbers, text, flags).

    With ``editable`` (the default) every cell can be edited, keeping its
    type; without, the table is for reading and picking only. For a
    readout of data the node computes, use ``Display(format="table")``.
    """
    _: KW_ONLY
    columns: Tuple[str, ...] = ()
    default: Tuple[Tuple[Any, ...], ...] = ()
    editable: bool = True

    datatype: ClassVar[str] = "list"
    kind: ClassVar[str] = "table"

    def __post_init__(self) -> None:
        object.__setattr__(self, "columns", tuple(str(c) for c in self.columns))
        object.__setattr__(self, "default", tuple(tuple(r) for r in self.default))

    def initial(self) -> Any:
        return [list(r) for r in self.default]


@dataclass(frozen=True)
class PermissionTree(ValueControl):
    """Access modes for paths under one or more folders (kind
    ``permission_tree``): a lazily listed file tree with a three-state box
    per path, cycling blocked → read → read + write.

    The value is the list of rules, ``[{"path": ..., "mode": "read" |
    "read_write" | "blocked"}, ...]`` (forward slashes). A rule covers its
    path's whole subtree and the longest matching rule wins (the host
    applies them), so a folder grant reaches files made later and a rule
    on a file overrides its folder.

    The folders the tree shows come from the node at run time, as a
    display of the control's name: ``ctx.display(name, {"roots": [...],
    "ceiling": None | [{"path", "mode"}, ...]})``. A ceiling caps every
    path at the mode it grants; a path then starts at its ceiling and can
    only be lowered (a downselect).
    """
    _: KW_ONLY
    default: Tuple[Any, ...] = ()

    datatype: ClassVar[str] = "list"
    kind: ClassVar[str] = "permission_tree"

    def initial(self) -> Any:
        return [dict(r) for r in self.default]


@dataclass(frozen=True)
class TextList(ValueControl):
    """An ordered list of text items (kind ``list``): include paths, tags,
    names. The value is the list of strings.

    With ``editable`` (the default) items are added from a field (showing
    ``placeholder``), removed, moved up and down, and edited in place;
    without, the list is for reading only.

    ``mode`` ``"folder"`` or ``"file"`` adds a browse button: the path
    picked in that dialog is added, unless it is listed already.
    """
    _: KW_ONLY
    default: Tuple[str, ...] = ()
    placeholder: str = ""
    editable: bool = True
    mode: str = ""

    datatype: ClassVar[str] = "list"
    kind: ClassVar[str] = "list"

    def __post_init__(self) -> None:
        if self.mode and self.mode not in LIST_MODES:
            raise ValueError(f"TextList {self.name!r}: mode must be one of {', '.join(LIST_MODES)} "
                             f"or empty, not {self.mode!r}")
        object.__setattr__(self, "default", tuple(str(s) for s in self.default))

    def initial(self) -> Any:
        return list(self.default)


#: How a :class:`Display` shows its value
#: (``weave_core::declaration::DISPLAY_FORMATS``).
DISPLAY_FORMATS = ("plain", "markdown", "code", "diff", "table", "plot")


@dataclass(frozen=True)
class Display(Control):
    """A read-only text readout, written with ``ctx.display()``.

    Never persisted and never an input: it is recomputed on every run.
    ``muted`` renders it de-emphasised (the usual status-line look).
    ``format="markdown"`` renders the text as Markdown, ``format="code"``
    as a source listing in ``language``, and ``format="diff"`` as a
    unified diff with added and removed lines marked (its line bodies
    highlighted as ``language`` where the front end can).
    ``format="table"`` shows a table: the value is
    ``{"columns": [...], "rows": [[...], ...]}``, or bare rows under the
    declared ``columns``. ``format="plot"`` draws line series: the value
    is ``{"x": [...] or None, "ys": [[...], ...]}`` (each series against
    ``x`` when it is as long, else against its index), or one series as a
    bare list of numbers.
    """
    _: KW_ONLY
    default: Any = ""
    muted: bool = True
    format: str = "plain"
    language: str = "python"
    columns: Tuple[str, ...] = ()

    persisted: ClassVar[bool] = False
    datatype: ClassVar[str] = "string"
    kind: ClassVar[str] = "display"

    def __post_init__(self) -> None:
        if self.format not in DISPLAY_FORMATS:
            raise ValueError(f"Display {self.name!r}: format must be one of "
                             f"{', '.join(DISPLAY_FORMATS)}, not {self.format!r}")
        object.__setattr__(self, "columns", tuple(str(c) for c in self.columns))


@dataclass(frozen=True)
class Progress(Control):
    """A read-only progress readout taking values in ``0.0 … 1.0``."""
    _: KW_ONLY
    default: float = 0.0

    persisted: ClassVar[bool] = False
    datatype: ClassVar[str] = "float"
    kind: ClassVar[str] = "progress"


#: What the colour of an :class:`Action`'s icon can say.
TONES = ("neutral", "success", "warning", "danger", "info", "accent")


@dataclass(frozen=True)
class Action(Control):
    """A button.  Clicking calls ``definition.<on_click>(ui)`` on the main thread.

    ``label`` is the button text, not a row caption. A label Weave knows
    ("Save", "Delete", "Refresh", ...; the Button Gallery node shows them all)
    brings its icon and colour. A button with a label of its own can name an
    ``icon`` and a ``tone`` (:data:`TONES`): what the icon's colour means, which
    the theme turns into a colour. With ``icon_only`` the button shows its icon
    alone and its label on hover, and shares a line with the ones next to it.
    """
    _: KW_ONLY
    on_click: str = ""
    enabled: bool = True
    icon: str = ""
    tone: str = ""
    icon_only: bool = False

    persisted: ClassVar[bool] = False
    datatype: ClassVar[str] = "any"
    kind: ClassVar[str] = "action"

    def __post_init__(self) -> None:
        if self.tone and self.tone not in TONES:
            raise ValueError(f"Action {self.name!r}: tone is one of {', '.join(TONES)}, not {self.tone!r}")


# ───────────────────────────── layout ─────────────────────────────────────

@dataclass(frozen=True)
class LayoutItem:
    """Presentation-only item: never named, never persisted."""
    kind: ClassVar[str] = "layout"


@dataclass(frozen=True)
class Separator(LayoutItem):
    """A horizontal rule."""
    kind: ClassVar[str] = "separator"


@dataclass(frozen=True)
class Heading(LayoutItem):
    """A section heading."""
    text: str = field(default="")
    kind: ClassVar[str] = "heading"


@dataclass(frozen=True)
class Dynamic(LayoutItem):
    """Where a dynamic node's ``structure()`` controls are placed.

    At most one per definition; without it they go after the static
    controls.  Renders nothing itself.
    """
    kind: ClassVar[str] = "dynamic"

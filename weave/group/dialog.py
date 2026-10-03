# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The group's configuration dialog (``docs/NODE_GROUPS_PLAN.md`` §2.6).

Three tabs edit a copy of the group's spec and a plan of rewiring:

* **Ports** -- one row per member port.  Exposed ports can be shown or
  hidden, renamed and reordered; a member input can be wired to a
  compatible member output, or set back to exposed.
* **Layout** -- the header icon (the group's or a member's), captions,
  the inferred layout, each split's orientation.
* **Members** -- give a member back to the canvas.

Nothing touches the canvas until OK: :meth:`GroupConfigDialog.edit`
returns a :class:`~weave.group.edit.GroupEdit`, which
:func:`~weave.group.edit.apply_edit` applies as one undo step.
"""

from __future__ import annotations

import copy
from typing import Any, Callable, Dict, List, Optional, Tuple

from lace.frameless_dialog import FramelessLaceDialog
from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QAbstractItemView, QCheckBox, QComboBox, QDialogButtonBox, QFormLayout,
    QHBoxLayout, QHeaderView, QLabel, QLineEdit, QListWidget, QListWidgetItem,
    QPushButton, QTableWidget, QTableWidgetItem, QTabWidget, QVBoxLayout, QWidget,
)

from weave.group.edit import GroupEdit, member_wires, wired_outside
from weave.group.layout import infer_layout
from weave.group.model import (
    GroupPortEntry, PortRef, Wire, default_port_label, reconcile_ports, restrict_spec,
    splits_of,
)
from weave.group.node import GroupNode
from weave.node.icons import get_node_icon_provider

__all__ = ["GroupConfigDialog", "EXPOSED", "COLUMNS"]

#: The "Wired to" choice for an input with no internal wire.
EXPOSED = "(exposed)"
#: Shown after ``EXPOSED`` for an input wired from outside the group.
FROM_OUTSIDE = " — wired from outside"

COLUMNS = ("Show", "Group label", "Member", "Port", "Type", "Direction", "Wired to")
COL_SHOW, COL_LABEL, COL_MEMBER, COL_PORT, COL_TYPE, COL_DIR, COL_WIRED = range(7)

_ORIENTATION_NAMES = {"h": "Side by side", "v": "Stacked"}

PortKey = Tuple[str, str]


class _PortInfo:
    """What the dialog needs of one member port."""
    __slots__ = ("member", "name", "is_output", "type_name", "port")

    def __init__(self, member: str, port: Any) -> None:
        self.member = member
        self.name = port.name
        self.is_output = bool(port.is_output)
        self.type_name = str(getattr(getattr(port, "port_type", None), "name", port.datatype))
        self.port = port

    @property
    def ref(self) -> PortRef:
        return PortRef(self.member, self.name, self.is_output)


class GroupConfigDialog(FramelessLaceDialog):
    """Edit one group: its ports, layout and members.

    Args:
        group: The group to configure.
        parent: The window to centre on.
        compatible: ``compatible(output_port, input_port)``, whether a
            member output may feed a member input; the port registry's
            datatype check by default.
    """

    def __init__(self, group: GroupNode, parent: Optional[QWidget] = None,
                 compatible: Optional[Callable[[Any, Any], bool]] = None) -> None:
        super().__init__(parent, resizable=True)
        self.setWindowTitle(f"Configure {group.header.full_title() or 'group'}")
        self._group = group
        self._original = copy.deepcopy(group.current_spec())
        self._spec = copy.deepcopy(self._original)
        self._titles = {uid: _title(n) for uid, n in group.members.items()}
        self._classes = {uid: type(n) for uid, n in group.members.items()}
        self._sizes = {uid: (float(n._width), float(n._total_height))
                       for uid, n in group.members.items()}
        self._ports: Dict[str, List[_PortInfo]] = {
            uid: [_PortInfo(uid, p) for p in list(n.inputs) + list(n.outputs)]
            for uid, n in group.members.items()
        }
        self._original_wires: List[Wire] = member_wires(group)
        self._wires: List[Wire] = list(self._original_wires)
        self._inputs: Dict[PortKey, Optional[PortKey]] = {}
        self._removed: List[str] = []
        self._dissolve = False
        self._compatible = compatible or _datatype_compatible
        self._rows: List[_PortInfo] = []
        self._orientation_combos: List[QComboBox] = []
        self._choices: Dict[PortRef, List[Optional[PortKey]]] = {}

        layout = self.contentLayout()
        layout.setContentsMargins(14, 12, 14, 12)
        layout.setSpacing(10)
        self.tabs = QTabWidget()
        self.tabs.addTab(self._build_ports_tab(), "Ports")
        self.tabs.addTab(self._build_layout_tab(), "Layout")
        self.tabs.addTab(self._build_members_tab(), "Members")
        layout.addWidget(self.tabs, 1)

        bottom = QHBoxLayout()
        self.ungroup_button = QPushButton("Ungroup")
        self.ungroup_button.setToolTip("Dissolve the group; its members return to the canvas")
        self.ungroup_button.clicked.connect(self._ungroup)
        bottom.addWidget(self.ungroup_button)
        bottom.addStretch(1)
        self.buttons = QDialogButtonBox(QDialogButtonBox.StandardButton.Ok
                                        | QDialogButtonBox.StandardButton.Cancel)
        self.buttons.accepted.connect(self.accept)
        self.buttons.rejected.connect(self.reject)
        bottom.addWidget(self.buttons)
        layout.addLayout(bottom)

        self._reconcile()
        self._refresh()
        self.resize(820, 460)

    # ── The result ───────────────────────────────────────────────────

    def edit(self) -> GroupEdit:
        """The changes made, for :func:`~weave.group.edit.apply_edit`."""
        return GroupEdit(spec=copy.deepcopy(self._spec), inputs=dict(self._inputs),
                         removed=list(self._removed), dissolve=self._dissolve)

    def _ungroup(self) -> None:
        self._dissolve = True
        self.accept()

    # ── Model ────────────────────────────────────────────────────────

    def kept(self) -> List[str]:
        """The members that stay, in reading order."""
        return list(self._spec.members)

    def _info(self, member: str, name: str, is_output: bool) -> Optional[_PortInfo]:
        return next((i for i in self._ports.get(member, [])
                     if i.name == name and i.is_output == is_output), None)

    def _entry(self, ref: PortRef) -> Optional[GroupPortEntry]:
        return next((e for e in self._spec.ports if e.ref == ref), None)

    def internal_source(self, member: str, port: str) -> Optional[PortKey]:
        """The member output feeding a member input, if any."""
        kept = set(self.kept())
        for w in self._wires:
            if (w.dst_member, w.dst_port) == (member, port) and w.src_member in kept:
                return (w.src_member, w.src_port)
        return None

    def internal_targets(self, member: str, port: str) -> List[PortKey]:
        kept = set(self.kept())
        return [(w.dst_member, w.dst_port) for w in self._wires
                if (w.src_member, w.src_port) == (member, port) and w.dst_member in kept]

    def is_wired_outside(self, info: _PortInfo) -> bool:
        return wired_outside(info.member, info.name, info.is_output, self.kept(), self._wires)

    def sources_for(self, member: str, port: str) -> List[PortKey]:
        """The member outputs that may feed this member input."""
        dst = self._info(member, port, False)
        found = []
        for uid in self.kept():
            if uid == member:
                continue
            for info in self._ports[uid]:
                if info.is_output and dst is not None and self._compatible(info.port, dst.port):
                    found.append((uid, info.name))
        return found

    def set_source(self, member: str, port: str, source: Optional[PortKey]) -> None:
        """Wire a member input from *source*, or (``None``) leave it exposed.

        Going back to the input's original choice brings back its
        original wire, an outside one included.
        """
        if source == self.internal_source(member, port):
            return
        key = (member, port)
        # An input takes one wire: whatever fed it goes.
        self._wires = [w for w in self._wires if (w.dst_member, w.dst_port) != key]
        original = [w for w in self._original_wires if (w.dst_member, w.dst_port) == key]
        was = next(((w.src_member, w.src_port) for w in original
                    if w.src_member in self._original.members), None)
        if source == was:
            self._wires.extend(original)
            self._inputs.pop(key, None)
        else:
            if source is not None:
                self._wires.append(Wire(source[0], source[1], member, port))
            self._inputs[key] = source
        self._reconcile()
        self._refresh()

    def remove_member(self, member: str) -> None:
        """Give *member* back to the canvas on OK.  Its pane and ports go
        now; its wires to the members that stay become outside wires."""
        if member not in self._spec.members:
            return
        self._removed.append(member)
        self._spec = restrict_spec(self._spec, [m for m in self._spec.members if m != member])
        self._reconcile()
        self._refresh()

    def set_visible(self, ref: PortRef, visible: bool) -> None:
        entry = self._entry(ref)
        info = self._info(*ref)
        if entry is None or info is None:
            return
        if not visible and self.is_wired_outside(info):
            return                      # a wired port can't be hidden
        entry.visible = visible

    def set_label(self, ref: PortRef, text: str) -> None:
        entry = self._entry(ref)
        if entry is None:
            return
        text = text.strip()
        default = default_port_label(self._titles.get(ref.member, ref.member), ref.port)
        entry.label = text if text and text != default else None

    def move(self, ref: PortRef, step: int) -> None:
        """Move an exposed port *step* places along its side."""
        side = self._spec.ports_on(ref.is_output)
        index = next((k for k, e in enumerate(side) if e.ref == ref), None)
        if index is None or not 0 <= index + step < len(side):
            return
        side[index].order, side[index + step].order = side[index + step].order, side[index].order
        self._refresh_ports()
        self.select_row(ref)

    def set_orientation(self, split_index: int, orientation: str) -> None:
        splits = splits_of(self._spec.layout)
        if 0 <= split_index < len(splits) and orientation in _ORIENTATION_NAMES:
            splits[split_index].orientation = orientation

    def reset_layout(self) -> None:
        """The layout inferred from where the members were placed."""
        kept = self.kept()
        if len(kept) < 2:
            return
        rects = {m: (*self._spec.offsets[m], *self._sizes[m]) for m in kept}
        self._spec.layout = infer_layout(rects)
        self._spec.members = self._spec.layout.members()
        self._refresh_layout()

    def _reconcile(self) -> None:
        """Expose what the wiring now leaves free, hide nothing new.

        A port exposed again gets its original entry back: label, place
        and all, so undoing a choice in the dialog is no change.
        """
        kept = self.kept()
        refs = {uid: [i.ref for i in self._ports[uid]] for uid in kept}
        self._spec.ports = reconcile_ports(self._spec.ports + self._original.ports,
                                           kept, refs, self._wires, renumber=False)

    # ── Ports tab ────────────────────────────────────────────────────

    def _build_ports_tab(self) -> QWidget:
        page = QWidget()
        layout = QVBoxLayout(page)
        self.port_table = QTableWidget(0, len(COLUMNS))
        self.port_table.setHorizontalHeaderLabels(list(COLUMNS))
        self.port_table.verticalHeader().setVisible(False)
        self.port_table.setSelectionBehavior(QAbstractItemView.SelectionBehavior.SelectRows)
        self.port_table.setSelectionMode(QAbstractItemView.SelectionMode.SingleSelection)
        self.port_table.setEditTriggers(QAbstractItemView.EditTrigger.NoEditTriggers)
        header = self.port_table.horizontalHeader()
        header.setSectionResizeMode(QHeaderView.ResizeMode.ResizeToContents)
        header.setSectionResizeMode(COL_LABEL, QHeaderView.ResizeMode.Stretch)
        layout.addWidget(self.port_table, 1)

        row = QHBoxLayout()
        self.up_button = QPushButton("Move up")
        self.down_button = QPushButton("Move down")
        self.up_button.clicked.connect(lambda: self._move_selected(-1))
        self.down_button.clicked.connect(lambda: self._move_selected(1))
        row.addWidget(self.up_button)
        row.addWidget(self.down_button)
        note = QLabel("Exposed ports in group order; ⚠ marks an input wired from outside, "
                      "which wiring it inside replaces.")
        note.setWordWrap(True)
        row.addWidget(note, 1)
        layout.addLayout(row)
        return page

    def rows(self) -> List[PortRef]:
        """The port table's rows, top to bottom."""
        return [i.ref for i in self._rows]

    def row_of(self, ref: PortRef) -> int:
        return self.rows().index(ref)

    def select_row(self, ref: PortRef) -> None:
        if ref in self.rows():
            self.port_table.selectRow(self.row_of(ref))

    def _move_selected(self, step: int) -> None:
        row = self.port_table.currentRow()
        if 0 <= row < len(self._rows):
            self.move(self._rows[row].ref, step)

    def _ordered_rows(self) -> List[_PortInfo]:
        kept = self.kept()
        exposed: List[_PortInfo] = []
        for is_output in (False, True):
            for entry in self._spec.ports_on(is_output):
                info = self._info(entry.member, entry.port, entry.is_output)
                if info is not None and entry.member in kept:
                    exposed.append(info)
        shown = {i.ref for i in exposed}
        internal = [i for uid in kept for i in self._ports[uid] if i.ref not in shown]
        return exposed + internal

    def _refresh_ports(self) -> None:
        table = self.port_table
        self._rows = self._ordered_rows()
        self._choices.clear()
        table.setRowCount(0)
        table.setRowCount(len(self._rows))
        for row, info in enumerate(self._rows):
            entry = self._entry(info.ref)
            outside = self.is_wired_outside(info)

            show = QCheckBox()
            show.setChecked(entry is not None and entry.visible)
            show.setEnabled(entry is not None and not outside)
            if entry is None:
                show.setToolTip("Wired inside the group: not a group port")
            elif outside:
                show.setToolTip("Wired to a node outside the group: it can't be hidden")
            show.toggled.connect(lambda on, r=info.ref: self.set_visible(r, on))
            table.setCellWidget(row, COL_SHOW, _centered(show))

            label = QLineEdit((entry.label or "") if entry is not None else "")
            label.setPlaceholderText(default_port_label(self._titles[info.member], info.name))
            label.setEnabled(entry is not None)
            label.editingFinished.connect(
                lambda r=info.ref, w=label: self.set_label(r, w.text()))
            table.setCellWidget(row, COL_LABEL, label)

            for col, text in ((COL_MEMBER, self._titles[info.member]), (COL_PORT, info.name),
                              (COL_TYPE, info.type_name),
                              (COL_DIR, "Output" if info.is_output else "Input")):
                table.setItem(row, col, QTableWidgetItem(text))

            if info.is_output:
                targets = self.internal_targets(info.member, info.name)
                text = ", ".join(self._port_name(t) for t in targets) or "—"
                table.setItem(row, COL_WIRED, QTableWidgetItem(text))
            else:
                table.setCellWidget(row, COL_WIRED, self._source_combo(info, outside))
        self.up_button.setEnabled(bool(self._rows))
        self.down_button.setEnabled(bool(self._rows))

    def _port_name(self, key: PortKey) -> str:
        return default_port_label(self._titles.get(key[0], key[0]), key[1])

    def _source_combo(self, info: _PortInfo, outside: bool) -> QComboBox:
        # The choices live here, not as item data: Qt can't compare
        # Python tuples, so findData would never find one.
        choices: List[Optional[PortKey]] = [None, *self.sources_for(info.member, info.name)]
        self._choices[info.ref] = choices
        combo = QComboBox()
        combo.addItem(EXPOSED + (FROM_OUTSIDE if outside else ""))
        for source in choices[1:]:
            combo.addItem(self._port_name(source))
        current = self.internal_source(info.member, info.name)
        combo.setCurrentIndex(choices.index(current) if current in choices else 0)
        if outside:
            combo.setToolTip("⚠ Wired from outside the group: an internal wire replaces it")
        combo.currentIndexChanged.connect(
            lambda index, i=info, c=choices: self.set_source(i.member, i.name, c[index])
            if 0 <= index < len(c) else None)
        return combo

    def source_combo(self, ref: PortRef) -> QComboBox:
        """The "Wired to" combo of a member input's row."""
        return self.port_table.cellWidget(self.row_of(ref), COL_WIRED)

    def source_choices(self, ref: PortRef) -> List[Optional[PortKey]]:
        """What a member input's combo offers, by index: ``None`` is
        exposed, then the compatible member outputs."""
        return list(self._choices.get(ref, []))

    def choose_source(self, ref: PortRef, source: Optional[PortKey]) -> None:
        """Pick *source* in a member input's combo, as the user would."""
        self.source_combo(ref).setCurrentIndex(self.source_choices(ref).index(source))

    def show_check(self, ref: PortRef) -> QCheckBox:
        return self.port_table.cellWidget(self.row_of(ref), COL_SHOW).findChild(QCheckBox)

    def label_edit(self, ref: PortRef) -> QLineEdit:
        return self.port_table.cellWidget(self.row_of(ref), COL_LABEL)

    # ── Layout tab ───────────────────────────────────────────────────

    def _build_layout_tab(self) -> QWidget:
        page = QWidget()
        layout = QVBoxLayout(page)
        self.icon_combo = QComboBox()
        self.icon_combo.setToolTip("The icon in the group's header")
        self.icon_combo.currentIndexChanged.connect(
            lambda _i: self.set_icon(self.icon_combo.currentData() or None))
        icon_form = QFormLayout()
        icon_form.addRow("Header icon:", self.icon_combo)
        layout.addLayout(icon_form)

        self.captions_check = QCheckBox("Show captions above the member panes")
        self.captions_check.setChecked(self._spec.captions)
        self.captions_check.toggled.connect(self._set_captions)
        layout.addWidget(self.captions_check)

        self.reset_button = QPushButton("Reset to the inferred layout")
        self.reset_button.setToolTip("Lay the panes out as the members were placed on the canvas")
        self.reset_button.clicked.connect(self.reset_layout)
        row = QHBoxLayout()
        row.addWidget(self.reset_button)
        row.addStretch(1)
        layout.addLayout(row)

        self._splits_host = QWidget()
        self._splits_form = QFormLayout(self._splits_host)
        layout.addWidget(self._splits_host)
        layout.addStretch(1)
        return page

    def _set_captions(self, on: bool) -> None:
        self._spec.captions = bool(on)

    def set_icon(self, member: Optional[str]) -> None:
        """Show *member*'s icon in the group's header; None for the
        group icon."""
        self._spec.icon = member

    def icon_choices(self) -> List[Optional[str]]:
        """The icon combo's entries: None (the group icon), then members."""
        return [self.icon_combo.itemData(i) or None for i in range(self.icon_combo.count())]

    def _refresh_icon_combo(self) -> None:
        combo = self.icon_combo
        provider = get_node_icon_provider()
        options = [("", "Group", GroupNode)]
        options += [(m, self._titles.get(m, m), self._classes[m]) for m in self.kept()]
        combo.blockSignals(True)
        combo.clear()
        for key, text, cls in options:
            icon = provider.for_menu(cls)
            if icon is not None:
                combo.addItem(icon, text, key)
            else:
                combo.addItem(text, key)
        combo.setCurrentIndex(max(0, combo.findData(self._spec.icon or "")))
        combo.blockSignals(False)

    def orientation_combos(self) -> List[QComboBox]:
        return self._orientation_combos

    def _refresh_layout(self) -> None:
        self._refresh_icon_combo()
        form = self._splits_form
        while form.rowCount():
            form.removeRow(0)
        self._orientation_combos = []
        for k, split in enumerate(splits_of(self._spec.layout)):
            names = " | ".join(self._titles.get(m, m) for m in split.members())
            combo = QComboBox()
            for key, text in _ORIENTATION_NAMES.items():
                combo.addItem(text, key)
            combo.setCurrentIndex(max(0, combo.findData(split.orientation)))
            combo.currentIndexChanged.connect(
                lambda _i, c=combo, idx=k: self.set_orientation(idx, c.currentData()))
            form.addRow(f"{names}:", combo)
            self._orientation_combos.append(combo)
        self.reset_button.setEnabled(len(self.kept()) >= 2)

    # ── Members tab ──────────────────────────────────────────────────

    def _build_members_tab(self) -> QWidget:
        page = QWidget()
        layout = QVBoxLayout(page)
        self.member_list = QListWidget()
        layout.addWidget(self.member_list, 1)
        row = QHBoxLayout()
        self.remove_button = QPushButton("Remove from group")
        self.remove_button.setToolTip("Give the member back to the canvas, below the group")
        self.remove_button.clicked.connect(self._remove_selected)
        row.addWidget(self.remove_button)
        self.members_note = QLabel()
        row.addWidget(self.members_note, 1)
        layout.addLayout(row)
        return page

    def _remove_selected(self) -> None:
        item = self.member_list.currentItem()
        if item is not None:
            self.remove_member(item.data(Qt.ItemDataRole.UserRole))

    def _refresh_members(self) -> None:
        self.member_list.clear()
        for uid in self.kept():
            item = QListWidgetItem(self._titles.get(uid, uid))
            item.setData(Qt.ItemDataRole.UserRole, uid)
            self.member_list.addItem(item)
        left = len(self.kept())
        self.remove_button.setEnabled(left > 0)
        if left < 2:
            self.members_note.setText("Fewer than two members: OK dissolves the group.")
        elif self._removed:
            names = ", ".join(self._titles.get(m, m) for m in self._removed)
            self.members_note.setText(f"Removed on OK: {names}")
        else:
            self.members_note.setText("")

    # ── Refresh ──────────────────────────────────────────────────────

    def _refresh(self) -> None:
        self._refresh_ports()
        self._refresh_layout()
        self._refresh_members()


def _centered(widget: QWidget) -> QWidget:
    host = QWidget()
    layout = QHBoxLayout(host)
    layout.setContentsMargins(0, 0, 0, 0)
    layout.addWidget(widget, 0, Qt.AlignmentFlag.AlignCenter)
    return host


def _title(node: Any) -> str:
    header = getattr(node, "header", None)
    if header is not None and hasattr(header, "full_title"):
        return header.full_title()
    return type(node).__name__


def _datatype_compatible(output_port: Any, input_port: Any) -> bool:
    from weave.node.port_utils import PortUtils
    return PortUtils.check_datatype_compatibility(output_port, input_port)

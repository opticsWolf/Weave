# How a node's form is laid out

The rules for the rows in a node, its mirror and the inspector: which spacing the renderer gives them,
which lines it draws by itself, and how a declaration groups its controls.

## What the renderer does for every node

Nobody declares these. They hold for the standard nodes and for plugins alike.

| Row | Height at 100 % | Holds |
|---|---|---|
| Field | 34 | a drop-down or a button |
| Typed | 32 | a number, a line of text or a path; the pale box makes the same gap look wider |
| Text | 22 | a check box, or a line of read-only text |
| Heading | 30 | a title followed by a line, with more room above than below |
| Separator | 10 | a line, 4 to 5 free above and below it |
| Tall | 156 and up | a list, table, tree, chart, code or Markdown |

1. **A line above the status.** The plain display named `status` always has a separator above it when
   another row is shown above. A declaration does not have to ask for it. One that does still gets a
   single line.
2. **Separators only separate.** A separator is drawn only between two shown rows. The first or last
   one of a form, the second of two in a row, and one directly above a heading or a collapsible
   section are not drawn, as those have a line of their own. This follows what is shown now, so hiding a whole group with `show_when` hides its line too.
3. **A heading is text followed by a line**, the look of a section's title without its arrow. It takes the place of a
   separator. One with no shown row below it, before the next heading, separator or the end, is not
   drawn.
4. **A status keeps its room.** A plain display declares how many `lines` it has (1 to 4, 1 if it says
   nothing). The node always keeps that much room, so it does not change height when a result comes in.
   Fewer lines stand at the top. More are joined to the last one with " · ", and the whole text is in
   the tooltip. A panel shows every line.

## How a declaration groups its controls

A group is a set of rows that answer one question: what to do, with which numbers, to which file.

- **Up to three rows** need no grouping.
- **From four rows**, put a separator between groups. A group has at least two rows, except the first:
  one control that decides what the others mean (a mode, a count) stands alone above a line.
- **Use a heading** instead when the group's name says something its labels do not: "Axis 0" above
  Start, Stop and Step, or "Limits" above three numbers. A form with headings has at least two.
- **Rows made by a count** (one filter rule, one dimension) each start with a heading that numbers them
  when one set has two or more rows. Their labels then drop the number.
- **A heading is one to three words**, first letter a capital, without a colon.
- **Buttons** stay with the rows they act on. A progress bar stays with the status.
- Do not declare a separator above the status.
- Advanced options that most people never touch belong in a collapsible section (`x-weave.section`),
  not under a heading.

Separators and headings have no name, are not saved, and never change what a node computes. A graph
file opens the same with or without them.

## Buttons

An `action` whose label Weave knows ("Save", "Delete", "Refresh" and about 200 more) brings its icon and the
colour of it. The **Button Gallery** and **Icon Button Gallery** nodes (Demo / Utility) show them all; the
list is `crates/weave-component/src/buttons.rs`.

```json
{"kind": "action", "name": "save", "label": "Save"}
{"kind": "action", "name": "tidy", "label": "Tidy up", "icon": "wand", "tone": "accent"}
{"kind": "action", "name": "undo", "label": "Undo", "icon_only": true}
```

- `icon` is the name of a file in `weave/resources/widget_icons`, for a button with a label of its own.
- `tone` is what the icon's colour means, never a colour: `success` (green) creates or commits, `danger`
  (red) destroys or stops, `warning` (yellow) asks for attention, `info` (blue) informs, `accent` is the
  theme's accent and `neutral` the text's colour. Each theme has its own shades.
- `icon_only` shows the icon alone, and the label on hover. Icon buttons that follow each other share a
  line, up to eight.

## `lines`

```json
{"kind": "display", "name": "status", "label": "Status", "lines": 2}
```

Two lines are for a result with two facts of equal weight, such as the shape and the dtype of an
array. A second line that only says that the node is done is not worth the room.

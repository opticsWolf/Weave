# Plugin components: controls a plugin describes and Weave draws

**Date:** 2026-12-24
**Status:** stages A, B, D and E are built. Not built: `weave-dev preview` (§8), and a
component in a first-party plugin (stage C; Silk will probably need the first).
`plugins/component-lab` has nine test nodes to try everything on.
**Read with:** [`RUST_APP_PLAN.md`](RUST_APP_PLAN.md) M3b (custom GPUI components),
[`OKFGRAPH_SESSION_AND_PLUGIN_PLAN.md`](OKFGRAPH_SESSION_AND_PLUGIN_PLAN.md) D6

---

## 1. What this adds

A plugin can bring a control that is not compiled into Weave or Lace. It sends a
*description*; Weave draws it. No plugin code runs in the window.

| | Step 1: composed | Step 2: drawn |
|---|---|---|
| **Made of** | Lace widgets in rows, columns, groups and tabs | lines, areas, shapes and text, with handles to drag |
| **For** | settings that belong together, mixers, compact forms | dials, envelopes, curve editors, meters, waveforms |
| **Look** | Lace's own, in every theme | theme colours, by name |

Both work the same in a node, the inspector, a pinned panel, a mirror, a group's
panel and a compiled app. All of them stay in sync, also while something is being
dragged (§5).

### Not part of this

- Loading GPUI code from a plugin. GPUI has no stable binary interface.
- Web views, network images, video, fonts and arbitrary colours.
- Silk's chat, decisions and run queue. They stay native (D6). This plan narrows
  D6 for controls inside nodes only; it does not bring back a general UI protocol
  for docks and windows.
- Free drawing: sketches, masks, annotations. That is a canvas, and belongs in a
  canvas-like node of its own, with tools, layers and room to work. The drawings here
  are graphs and figures that show and edit a node's values.
- A scripting language. Bindings and a few arithmetic operators are all there is.

---

## 2. What exists today

| Piece | Where | What it means here |
|---|---|---|
| Kinds named `x-<vendor>.<kind>` | `weave-protocol`, `weave-lint` | A plugin may declare one already. Its value is saved and undone like any other. |
| Compiled renderers | `weave-gpui-ext::ControlRenderer` | Stay, and win over a description of the same kind. |
| Read-only fallback | `render_opaque_fallback` | What an `x-` kind shows without a renderer. |
| One form for every place | `CanvasView::form` | Node, inspector and mirrors all draw this form. **It is the point to sync through.** |
| Text drafts per place | `EditBuffer`, keyed by node, field, place | A focused box keeps its cursor; the others follow the node. |
| Item views | `InspectorPanel::item_views` | Folders of a tree open and close as one in every place. The precedent for §5.3. |
| Live displays | `node.live` | Reach the front end without a full read of the node. |

Four gaps the work has to close:

1. **A plugin cannot make a control tall.** The form looks for `tall` or `size` in
   the control's row, but `ControlDecl` has neither field, so they are dropped
   when the declaration is read. The only test that covers it builds the row by hand.
2. **A control is measured from its own field only** (`ControlMeasure`). A
   component's height can depend on other controls and on what is folded open.
3. **A drag is not one undo step for certain.** `CanvasView::set_param` always uses
   the 600 ms window, so a drag that pauses for longer becomes two steps today.
4. **The GPUI front end does not use `debounce_ms`.** Not needed here, but plugin
   authors will expect it to work.

---

## 3. The main idea: a component is a layout over ordinary controls

The node keeps declaring ordinary controls, one per value. The component is one
more control that says how to show them together:

```json
{
  "controls": [
    { "kind": "float", "name": "low",  "label": "Low",  "role": "INTERNAL",
      "datatype": "float", "default": 20.0, "minimum": 0, "maximum": 100 },
    { "kind": "float", "name": "high", "label": "High", "role": "INTERNAL",
      "datatype": "float", "default": 80.0, "minimum": 0, "maximum": 100 },
    { "kind": "display", "name": "level", "role": "DISPLAY", "datatype": "float" },
    { "kind": "action", "name": "reset", "label": "Reset", "role": "ACTION",
      "datatype": "any", "on_click": "reset" },

    { "kind": "x-acme.range", "name": "range", "role": "DISPLAY",
      "datatype": "any", "persisted": false,
      "owns": ["low", "high", "level", "reset"],
      "view": {
        "format": "weave-control-view-1",
        "root": { "column": [
          { "row": [
            { "label": "Range" },
            { "value": { "text": "{low:.0} – {high:.0} %" }, "align": "end" }
          ] },
          { "slider": { "bind": "low" } },
          { "slider": { "bind": "high" } },
          { "row": [
            { "progress": { "bind": "level", "from": [0, 100] }, "grow": 1 },
            { "button": { "press": "reset" } }
          ] }
        ] }
      } }
  ]
}
```

- **`view`** is the description.
- **`owns`** names the controls the component shows. They get no row of their own.

Why this shape, and not one control with a big object as its value:

- **Each value is its own parameter.** Undo, saving, wires into inputs, limits,
  Copy Value, Reset, agents and `param.set` need nothing new.
- **Two people cannot overwrite each other.** Changing `low` never sends `high`.
- **It degrades well.** A Weave that does not know `view` drops both fields and
  draws the ordinary rows. The node stays fully usable; the component itself
  shows as one read-only line.
- **A wire greys out the right part.** The slider for `low` is off while the input
  `low` is wired, the rest is not.

Rules for `owns`:

- An owned control exists in the same node, has a name, and is owned once.
- A control the view uses but does not own keeps its row as well.
- If the component is hidden by its own `show_when`, so are the controls it owns.
- If the view cannot be used (an unknown format or part, over a limit, an error),
  `owns` is ignored and the ordinary rows are shown.
- An owned value control that the view shows nowhere keeps its row. So no setting
  can become unreachable.

### 3.1 What a binding can name

| Written | Means | Can be written to |
|---|---|---|
| `"low"` | control `low` of this node | yes, as `param.set` |
| `"display:level"` | the display `level`; `"level"` works too if the name is unique | no |
| `"ui:tab"` | view state: an open section, the current tab (§5.3) | yes, never saved |
| `"let:ax"` | a named intermediate value of the view (§4.4) | no |
| `"item:x"` | a member of the current item inside `each` (§4.5) | through a handle only |

A binding reaches **its own node only**. There is no path to other nodes, the
graph, files or settings.

---

## 4. The description

### 4.1 Frame

```json
{
  "format": "weave-control-view-1",
  "root": { "column": [] },
  "let": {},
  "ui": { "tab": 0, "advanced": false },
  "min_width": 180
}
```

`ui` lists the view state with its starting values. Only state listed here exists.
`min_width` is in logical pixels, the unit of all sizes here: 100 % zoom at the
normal font size.

### 4.2 Step 1: the parts

Every part is an object with **one** part name, plus these optional properties:

| Property | Meaning |
|---|---|
| `grow` | share of the free width in a row, default 0 |
| `align` | `start`, `center`, `end` |
| `when` | show only if true (§4.4); a hidden part takes no room |
| `enabled` | grey out if false, on top of the control's own state |
| `tooltip` | default: the bound control's description |

**Containers**

| Part | Content | Drawn with |
|---|---|---|
| `column`, `row` | a list of parts | layout |
| `group` | `title`, `children` | `GroupBox` |
| `section` | `title`, `open: "ui:…"`, `children` | `CollapsibleGroupBox` |
| `tabs` | `bind: "ui:…"`, `pages: [{title, children}]` | `TabBar` |

**Reading**

| Part | Content | Drawn with |
|---|---|---|
| `label` | text | muted caption |
| `value` | `text` with places such as `{low:.1}` | readout |
| `icon` | a name from Weave's icon set | icon |
| `tag` | `text`, `tone` | `Tag` |
| `progress` | `bind`, `from`, `shape: bar or ring` | `ProgressBar`, `ProgressRing` |
| `separator` | nothing | `Separator` |

**Editing**

| Part | Control it binds | Drawn with |
|---|---|---|
| `slider`, `dial` | `float`, `int` | `Slider`, `Dial` |
| `number` | `float`, `int` | `SpinBox` |
| `checkbox`, `switch` | `bool` | `CheckBox`, `Switch` |
| `choice`, `segmented` | `choice` | `ComboBox`, `Segmented` |
| `text` | `text` | `LineEdit` |
| `button` | `press`: an `action` control | `PushButton` |

**Anything else**

| Part | Content |
|---|---|
| `field` | any ordinary control by name, drawn as its usual row: a table, code, a path, Markdown, a plot, a permission tree |
| `draw` | a drawing (step 2) |

Limits, step, decimals, suffix, options, label and enabled state come **from the
bound control's declaration**. The view does not repeat them, so they cannot
disagree.

`field` keeps the list of parts short. A component that needs a table embeds the
real one, with everything it already does.

### 4.3 Text

`{name}` puts a value into text, `{name:.2}` with two decimals, `{{` is a brace. A
choice shows its label. A missing value shows as an en dash. Text is plain: no
markup, no links.

### 4.4 Values and conditions

A value is a number, a binding, or one operator. Operators may be nested up to
eight deep:

| Operator | Result |
|---|---|
| `{"add": [a, b, …]}`, `{"mul": [a, b, …]}` | sum, product |
| `{"sub": [a, b]}`, `{"div": [a, b]}` | difference, quotient (division by zero gives 0) |
| `{"min": […]}`, `{"max": […]}` | smallest, largest |
| `{"map": v, "from": [a, b], "to": [c, d]}` | scaled and kept inside `to`; `"scale": "log"` for a logarithmic `from` |

A condition is `{"bind": …}` with one of `is`, `in`, `above`, `below`, or `all`,
`any`, `not` over conditions.

`let` names a value for reuse. The order they are written in does not matter, since
JSON objects have none to rely on; two that need each other are refused, so there are
no loops. Everything always ends, and the cost is known when it is read.

### 4.5 Step 2: drawings

```json
{ "draw": { "size": [240, 96], "fit": "stretch_x", "label": "Envelope",
            "shapes": [], "handles": [] } }
```

`size` is the drawing's own coordinate system, origin top left. Its height is also
its height in logical pixels, so the layout knows it without drawing.

`fit` says what happens when the place is wider, as a panel often is:

| `fit` | Effect |
|---|---|
| `center` (default) | keeps its proportions, centred |
| `stretch_x` | x is stretched to the width; text, line widths and handles are not |

**Shapes**

| Shape | Content |
|---|---|
| `line` | `from`, `to` |
| `polyline` | `points`, `closed` |
| `area` | `points`, `base`: filled down to that y |
| `rect` | `at`, `size`, `radius` |
| `ellipse` | `center`, `radius: [x, y]` |
| `arc` | `center`, `radius`, `start`, `sweep`, in degrees, 0 at the top, clockwise |
| `text` | `at`, `text`, `anchor`, `size: small, normal or large` |
| `icon` | `at`, `name`, `size` |
| `grid` | `x` and `y` steps |
| `each` | `in`: a list, `shapes`: repeated for each item |

Style: `stroke`, `fill`, `width`, `dash`, `opacity`, and `when` as in §4.2.

**Colours are names**, so a drawing follows the theme and the node's own colour:
`accent`, `text`, `muted`, `surface`, `border`, `success`, `warning`, `danger`, and
`series-1` to `series-8` (the theme's wire colours of eight port types that are far
apart in every theme).

**Data.** `points` is a list of pairs, or `{"data": "display:wave", "x": [0, 240],
"y": [90, 6]}`: a list of numbers, or `[x, y]` pairs, from a display or a list
control. Weave reduces long data to what the width can show, keeping each
column's smallest and largest value, so peaks stay visible.

**Handles**

```json
{ "id": "decay", "at": ["let:dx_end", "let:sy"], "shape": "dot",
  "label": "Decay and sustain",
  "drag": {
    "x": { "bind": "decay",   "per": [70, 2000] },
    "y": { "bind": "sustain", "per": [84, -1.0] }
  } }
```

- A drag is **relative**: moving 70 units to the right adds 2000 to `decay`. The
  value does not jump when the handle is grabbed off-centre, and no inverse
  formula is needed.
- Results are kept inside the control's own limits and rounded to its step. Shift
  drags ten times finer.
- `on_click` does `{"set": {"selected": "band-3"}}`, `{"press": "pick"}`, or both,
  set first. Both together are one undo step (`history.begin` and `history.end`, closed at once). This is how a plugin learns *what*
  was clicked, because `node.press` carries no data of its own.
- `region` is a handle without a visible shape: `rect`, `ellipse` or `points`.
- The hit area is at least 16 screen pixels wide at any zoom. The topmost wins.

**Points of a graph.** A handle with `points` is many: one for each row of a `table`
control, for a curve, a gradient or a set of keyframes.

```json
{ "id": "curve", "label": "Point", "points": {
    "in": "curve",
    "x": { "item": 0, "from": [0, 1], "to": [0, 240], "step": 0.01 },
    "y": { "item": 1, "from": [0, 1], "to": [140, 0], "step": 0.01 },
    "add": true, "remove": true, "min": 2, "max": 32,
    "sorted": true, "lock_ends": true } }
```

- `item` is the column. `from` are its values at the two ends of `to`, in the
  drawing's coordinates. One pair of ends says where a point is, how a drag changes it
  and what a double click means, so the three cannot disagree. Limits come from `from`.
- `add`: a double click on a free spot makes a point there; Insert makes one halfway to
  the next. `remove`: Delete, Backspace, or **Remove Point** in the right-click menu.
  `min` and `max` bound both; there are never more than 256 handles.
- `sorted` (default) keeps the points in order of x: one stops at its neighbours.
  `lock_ends` keeps the first and last at their x, and they cannot be removed.
- A new row copies the other columns of the point before it.
- One gesture is one new value of the whole table and one undo step.

A line goes through the same rows with
`"points": { "each": "curve", "at": [ { "map": "item:0", ... }, { "map": "item:1", ... } ] }`.
The table itself can stand beside it as a `field`; both change the same control.

### 4.6 Drawings the plugin computes

Sometimes only the plugin can work out the picture. It then sends shapes as an
ordinary display, and the view shows them:

```json
{ "draw": { "size": [240, 96], "scene": "display:scene", "handles": [] } }
```

The display's value is `{"format": "weave-scene-1", "shapes": […]}`, with the
shapes of §4.5 as plain numbers. It arrives the way every display does, so all
places show the same picture.

**Handles always stay in the view, not in the scene.** A drag then never waits for
the plugin: the handle follows the pointer at once, and the plugin's new picture
follows when it is ready.

### 4.7 Worked example: an envelope

Four ordinary controls, drawn as one curve with three handles. Every number in it
is used by the tests in §9.

```json
{
  "controls": [
    { "kind": "float", "name": "attack",  "label": "Attack",  "role": "INTERNAL", "datatype": "float",
      "default": 200.0, "minimum": 0, "maximum": 2000, "step": 1, "suffix": " ms" },
    { "kind": "float", "name": "decay",   "label": "Decay",   "role": "INTERNAL", "datatype": "float",
      "default": 400.0, "minimum": 0, "maximum": 2000, "step": 1, "suffix": " ms" },
    { "kind": "float", "name": "sustain", "label": "Sustain", "role": "INTERNAL", "datatype": "float",
      "default": 0.6, "minimum": 0, "maximum": 1, "step": 0.01 },
    { "kind": "float", "name": "release", "label": "Release", "role": "INTERNAL", "datatype": "float",
      "default": 800.0, "minimum": 0, "maximum": 5000, "step": 1, "suffix": " ms" },

    { "kind": "x-acme.envelope", "name": "envelope", "role": "DISPLAY",
      "datatype": "any", "persisted": false,
      "owns": ["attack", "decay", "sustain", "release"],
      "view": {
        "format": "weave-control-view-1",
        "ui": { "numbers": false },
        "let": {
          "ax":     { "map": "attack",  "from": [0, 2000], "to": [0, 70] },
          "dx":     { "map": "decay",   "from": [0, 2000], "to": [0, 70] },
          "rx":     { "map": "release", "from": [0, 5000], "to": [0, 70] },
          "sy":     { "map": "sustain", "from": [0, 1],    "to": [90, 6] },
          "dx_end": { "add": ["let:ax", "let:dx"] },
          "hold":   { "add": ["let:dx_end", 30] },
          "end":    { "add": ["let:hold", "let:rx"] }
        },
        "root": { "column": [
          { "draw": {
            "size": [240, 96], "fit": "stretch_x", "label": "Envelope",
            "shapes": [
              { "grid": { "x": 40, "y": 28 }, "stroke": "border" },
              { "area": { "base": 90, "points": [
                  [0, 90], ["let:ax", 6], ["let:dx_end", "let:sy"],
                  ["let:hold", "let:sy"], ["let:end", 90] ] },
                "fill": "accent", "opacity": 0.2 },
              { "polyline": { "points": [
                  [0, 90], ["let:ax", 6], ["let:dx_end", "let:sy"],
                  ["let:hold", "let:sy"], ["let:end", 90] ] },
                "stroke": "accent", "width": 2 }
            ],
            "handles": [
              { "id": "attack", "at": ["let:ax", 6], "label": "Attack",
                "drag": { "x": { "bind": "attack", "per": [70, 2000] } } },
              { "id": "decay", "at": ["let:dx_end", "let:sy"], "label": "Decay and sustain",
                "drag": { "x": { "bind": "decay", "per": [70, 2000] },
                          "y": { "bind": "sustain", "per": [84, -1.0] } } },
              { "id": "release", "at": ["let:end", 90], "label": "Release",
                "drag": { "x": { "bind": "release", "per": [70, 5000] } } }
            ]
          } },
          { "section": { "title": "Numbers", "open": "ui:numbers", "children": [
            { "row": [ { "number": { "bind": "attack" },  "grow": 1 },
                       { "number": { "bind": "decay" },   "grow": 1 } ] },
            { "row": [ { "number": { "bind": "sustain" }, "grow": 1 },
                       { "number": { "bind": "release" }, "grow": 1 } ] }
          ] } }
        ] }
      } }
  ]
}
```

---

## 5. Mirrors, the inspector and staying in sync

### 5.1 The rule

**A component keeps no value of its own.** It is a picture of the node's form, and
every place draws the same form. A mirror does not copy another mirror; both read
the same source.

```text
        plugin displays          undo, redo, agents, other windows
              │                              │
              ▼                              ▼
        ┌───────────────── the node ──────────────────┐
        │  saved values · displays · enabled · wires  │
        └──────────────────────┬──────────────────────┘
                               │  + values being dragged (§5.2)
                               │  + view state (§5.3)
                     CanvasView::form(uid)
          ┌──────────────┬─────┴────────┬───────────────┐
        node         inspector       mirror(s)      group panel,
     (at any zoom)                                  compiled app
          └──────────────┴─────┬────────┴───────────────┘
                               ▼
                 one edit path: param.set, node.press
```

### 5.2 While something is dragged

If the places waited for the node, a mirror could lag behind the pointer,
especially with a remote session. So a drag has a shared, temporary value:

- `CanvasView` holds **live edits**: for a node and control, the value now, the
  value at the start, and which gesture owns it.
- `CanvasView::form` puts live edits over the node's values. **Every place shows
  the drag in the same frame, and none of them needs code for it.** The layout
  measures the same form, so a node cannot differ from its own mirror.
- The value goes to the node at most 30 times a second, always the newest, and
  once more on release. An evaluation follows as it does for a slider today.

| Moment | What happens |
|---|---|
| Press on a handle or slider | the gesture starts and remembers the starting value |
| Move | the live edit changes, all places redraw, a throttled `param.drag` |
| Release | the last value is sent; the answer (perhaps rounded by the node) replaces the live edit |
| Escape | the starting value is sent, no undo step remains |
| The node refuses the value | the live edit goes, all places snap back, the reason is in the status line |
| The value changes elsewhere meanwhile | the drag wins until release |
| Undo during a drag | the drag is cancelled first, then undo runs |
| A wire is connected, the control is disabled or hidden | the gesture ends at the last value sent |
| The panel closes or the node is removed | the gesture ends; nothing is sent to a node that is gone |
| A second drag of the same control in another place | refused while the first one runs |

**One gesture is one undo step**, however slow it is and however many controls it
moves. The folding the history has today is not enough: `window` splits a drag that
pauses, `run` ends as soon as a second control changes (the decay handle moves two),
and an open `history.begin` would swallow an agent's edits made meanwhile. So
`weave-control 1.1-draft` has **`param.drag`**, a `param.set` with a `gesture` number.
It is a method of its own because `param.set` is frozen in 1.0. A server without it
gets `param.set`, and the undo steps are then those of its 600 ms window:

- Edits with the same number fold into one step, across controls of one node.
- Edits without it, or with another, are steps of their own and end the fold.
- With `cancel`, the values go back and the step is dropped. That is Escape.

### 5.3 Which state is shared

| State | Shared by all places | Saved | Why |
|---|---|---|---|
| Values, displays, enabled, wired | yes | values: with the graph | they belong to the node |
| A value being dragged | yes | no | §5.2 |
| Open sections, current tab (`ui:`) | yes | no | a node's tree already opens as one everywhere |
| Selected handle | yes | no | the same point is lit in node and mirror |
| Hover, focus, pressed | no | no | belongs to one pointer |
| Cursor and unfinished text | no | no | as text boxes work today; the others show the last valid value |
| Scroll position | no | no | places differ in height |

A section opened in the mirror therefore opens in the node, and the node grows. A
plugin that wants a panel to show more than the node can use
`{"bind": "ui:place", "is": "panel"}`. `ui:place` is `node` or `panel`, set by
Weave and read-only. It is the only thing that may differ between places by design.

View state belongs to one window and lasts until the node is removed or the
session closes. State worth saving should be an ordinary control; `ui:` cannot be
saved on purpose, so it never marks a file as changed.

### 5.4 Other windows and clients

Another window or a control client sees the values the node has: up to 30 updates
a second during a drag, and the final one. Live edits and view state stay in the
window they were made in. For a list edited as a whole (§4.5), the last writer
wins, as for every control today. That is one more reason to prefer one control
per value.

### 5.5 Different sizes

| | Node | Panel or mirror |
|---|---|---|
| Width | the node's, at least `min_width` | the panel's; narrower than `min_width` scrolls |
| Zoom | canvas zoom times font size | font size |
| Height | known before drawing (§6.2) | grows with its content |
| Long text | cut short, whole on hover | wraps |
| A drawing | at `size` height | the same height, `fit` decides the width |
| Accent colour | the node's colour | the panel's, as it is today |

---

## 6. How it is built

### 6.1 Where the code goes

| Crate | New | Contents |
|---|---|---|
| `weave-core` | fields of `ControlDecl`; gestures in the history | `tall`, `view`, `owns` |
| `weave-component` | a crate of its own, so the linter needs no canvas | reading and checking a view, bindings, turning a drawing into plain shapes and hit areas. **No GPUI**, so tests need no window. |
| `weave-view` | `component.rs` | the form as a view's source, and measuring |
| `weave-view` | `canvas/live_edit.rs`, in `CanvasView` | live edits and view state |
| `weave-gpui` | `inspector_pane/component_pane.rs` | parts to Lace widgets, with the inspector's own builders (`spin_box`, `combo_box`, `check_box`, `press_button`) |
| `weave-gpui` | `inspector_pane/drawn_pane.rs` | paints shapes, turns pointer and keys into gestures |
| `weave-gpui` | `inspector_pane/component_parts.rs` | what those two share |
| `weave-lint` | rules WL131 to WL137 | §7 |

The renderer lives in the app because text boxes, item views and the panels'
widgets live there. Functions there get the parts they need, as the inspector's
do, not the whole window.

Which renderer an `x-` kind gets, in this order: a compiled `ControlRenderer`, its
`view`, the read-only line.

A view is read once per declaration and kept, not once per frame.

### 6.2 Measuring

The canvas must know a node's height before drawing it.

- `ControlMeasure` gets the whole form and the view state, not only the field.
- Measuring is arithmetic in `weave-view`: a column adds up, a row takes its
  tallest part, a closed section is its title, a hidden part is nothing, a drawing
  is its `size`, `field` is what the control measures today.
- This also closes gap 1 of §2. A component says its height through its content,
  and `x-` kinds without a view get a real `tall` field.

### 6.3 On the canvas

- A press on a part or handle belongs to the component. It selects the node and
  brings it to the front, but does not drag it. That goes for an empty part of a
  drawing too, as for every other field of a node.
- Over a slider, dial or number box the wheel changes the value, as it does over a
  node's own. Elsewhere, drawings included, it zooms the canvas.
- The right-click menu of a part is the bound control's own: Copy Value, Paste,
  Reset. That includes handles.
- A covered node gets no clicks, and an open dialog blocks all input, as now.
- A component is clipped to its box. It cannot draw over the node's title, its
  ports, other nodes or Weave's own dialogs.

### 6.4 Keyboard and accessibility

Handles are reached with Tab in the order written. Arrow keys move one step, with
Shift ten; Home and End go to the limits. Keys within 600 ms are one undo step.
`label` is required for a drawing and every handle, and names it for assistive
technology, with the bound value as its value.

### 6.5 Compiled apps

An app built with `weave-dev compile --target app` shows mirrors of nodes through
the same panel code, so components appear there as well. The compiler carries whole
declarations, `view` and `owns` included; no test builds such an app yet. An app
without a canvas has only `panel` places.

---

## 7. Rules, limits and versions

### 7.1 Limits

| | Limit | Beyond it |
|---|---|---|
| Size of one view | 64 KB | refused, ordinary rows shown |
| Parts in a view | 200 | refused |
| Nesting | 8 | refused |
| Shapes in a drawing, `each` included | 2 000 | the rest is not drawn, one warning |
| Points of one line, after reduction | 4 096 | reduced further |
| A scene from the plugin | 1 MB, 30 a second | the newest wins |

A mistake in a view never stops a plugin from loading. The plugin's row in the
Plugins dialog says what is wrong.

### 7.2 Checks

| Rule | Severity | Finds |
|---|---|---|
| WL131 | warning | an unknown `format`, part, shape or property. An unknown property is skipped; with the others the view is not used |
| WL132 | error | a binding to a control that does not exist, or of the wrong kind |
| WL133 | error | `owns` naming a missing control, one owned twice, or the component itself |
| WL134 | warning | an owned value control the view never shows |
| WL135 | error | the same text or number control edited twice in one node: two boxes would share a cursor |
| WL136 | error | over a limit; `let` values that need each other |
| WL137 | warning | a drawing or handle without a `label` |

*Error* here means the view is not used and `weave-lint` fails. At run time the
node still loads, with its ordinary rows. This differs from other errors, which
refuse the set, so the [SDK guide](../sdk/README.md) says it explicitly.

### 7.3 Versions

- `view` and `owns` are optional additions, so they go into a new minor revision,
  `weave-declaration 2.1-draft`. Revision 2.0 is frozen and is not edited. The
  `format` stays `weave-declaration-2`.
- While it is a draft, only hosts that accept drafts use it. The Weave window
  does; elsewhere the ordinary rows are shown.
- An older Weave ignores both fields. `ControlDecl` skips fields it does not know.
- `view.format` has its own number, so parts can be added without touching the
  declaration.
- The saved state's signature covers names, kinds and types only. Changing a view
  never makes a saved graph incompatible. On a plugin reload the view changes in
  place, and values and view state stay.

### 7.4 Safety

A view is data. It cannot run code, open links, read files or reach the network,
and it reaches only its own node. Pressing a button in it is `node.press`, with the
permissions the plugin already has. Components appear only inside their node's
form, never in the Plugins dialog or a permission question.

---

## 8. For plugin authors

**Rust:** a field of the derive macro, with the view in a file beside the source. The
file is compiled in; `weave-lint` checks it.

```rust
#[param(kind = "x-acme.envelope", role = "DISPLAY",
        owns = &["attack", "decay", "sustain", "release"], view = "../views/envelope.json")]
envelope: Json,
```

**Python and TypeScript:** the same JSON as a dictionary or object. Small helpers may
follow once the format is settled.

**To try one by hand:** `plugins/component-lab`; its manifest says how to run it.

Not built yet: `weave-dev preview <declaration.json>` opens the component as a node, a panel and a
mirror side by side, in a light and a dark theme, and reloads when the file
changes.

---

## 9. Order of work

Each stage is useful by itself and ends with its tests.

| Stage | Contents | Done when |
|---|---|---|
| **A. Groundwork** | live edits and view state in `CanvasView`; `gesture` in `param.set` and the history; measuring with the whole form; `tall` fixed | an ordinary slider dragged in a mirror moves in the node in the same frame, and a slow drag is one undo step |
| **B. Step 1** | `view` and `owns`, the reader, bindings, parts, measuring, WL131 to WL136 | the range example of §3 works in node, inspector, mirror, group panel and compiled app |
| **C. A real one** | one component in a first-party plugin, `weave-dev preview`, the Rust and Python way to declare it | it ships, and its node still works in a Weave without this |
| **D. Step 2** | drawings, handles, bound data, keyboard, WL137 | the envelope of §4.7 works everywhere |
| **E. Step 2, more** | point lists, plugin scenes | a curve editor and a live meter work |
| **F. Freeze** | `weave-declaration 2.1` becomes stable, the author's guide | two plugins use it without a change to the format |

Stage A improves ordinary sliders and mirrors even if nothing else is built.

### 9.1 Sync tests

These run for every editing part and for handles, with the node on the canvas, the
inspector on it, two mirrors, and its group's panel all open:

1. Drag in one place: all others show the value in the same frame.
2. Release: the node's value, all places and the saved file agree.
3. One drag with a pause of a second, also of a handle that moves two controls: one
   undo step. Undo returns every place.
4. Escape: the starting value everywhere, no undo step, the file not marked changed.
5. The node rounds or refuses the value: all places show the node's value.
6. An agent sets this value, and another one, during a drag: its edit is a step of
   its own.
7. The input is wired: the part greys out everywhere, and an ongoing drag ends.
8. Type in the mirror: the node follows and the cursor stays where it is.
9. Open a section in the mirror: it opens in the node, which grows to fit.
10. Close the mirror, remove the node, reload the plugin, each during a drag.
11. At 25 %, 100 % and 300 % zoom: same values, nothing outside its box.
12. The same graph in a build that ignores `view`: every value can be edited.

`weave-view` tests cover 1 to 7 and 10 without a window. The shell tests cover all
of them with one.

---

## 10. Decisions

| | Question | Decided (2026-12-24) |
|---|---|---|
| 1 | Do sections and tabs open together in node and mirror, or separately? | together, as trees do |
| 2 | Should a drag recompute the graph while it moves, or on release? | while it moves, as sliders do; `"commit": "release"` on a slider, dial or handle for slow nodes |
| 3 | Which plugin gets the first component? | a test plugin with many combinations, `plugins/component-lab`; a first-party one later |

Still open:

| | Question | Suggested |
|---|---|---|
| 4 | May a plugin use its own colours? | no; names only, until someone needs more |

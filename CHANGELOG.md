# Changelog

All notable changes to Weave are recorded in this file. Version numbers refer
to the Weave workspace and its `weave-gpui` / `weave-dev` binaries.

## Unreleased

### Working with agents

- **Agents can ask you a question.** **Decisions** shows an agent's question
  with its prompt, optional reason and up to five choices. You can type an
  answer, pick a choice, or decline; a blank answer or one over 4000 characters
  is refused with a message and your draft stays in the field. A question is
  never shown with Allow or Deny, and is never treated as an approval. While a
  question waits the run shows as waiting. Weave announces typed-answer support
  in the background when it starts, and again whenever a set loads or reloads
  or a crashed service process restarts, without needing the panel open, so an
  old host and a new plugin stay compatible and a slow plugin never delays the
  window.
- **A node's title can be shown in the run.** Beside `$uid`, a graph may send
  `$title`; Weave shows it as a display label only, never saves it in node
  state and never uses it to find a node or worker. A missing or blank title
  is simply omitted.
- **Transcript** and **Prompt** have a list of the graph's agents. They follow the selected agent, can be
  pinned to one, and do not switch while a message is being written. The list shows who works and who waits
  for an answer.
- Messages are easier to tell apart: yours are tinted on the right, the agent's are neutral on the left, with
  an icon and the time. A finished tool call folds to one line.
- Prompt takes PNG, JPEG, GIF, WebP and SVG pictures and text files: with the paper clip, by drag and drop or
  pasted. The transcript shows pictures, also those a tool answers with, and draws Mermaid diagrams. A click
  enlarges a picture, and buttons copy or save it.
- An agent node says in words what it does or what it waits for. The raw data under it is gone.
- A plugin's node can put a control's label above it (`label_above`), for lists and trees.
- An entry of a tick list can have settings of its own: a pencil beside it opens them in a small dialog. A
  plugin declares them as the option's `settings`, and names the `x-weave.settings` control that keeps them in
  `settings_in`.

### Panels and menus

- **Prompt**, **Run queue**, **Transcript** and **Decisions** have an icon each on their tab and in the menu,
  and stand in that order, whichever was opened first.
- The text box in **Prompt** fills its panel. Prompt, Run queue and Decisions get a scrollbar when their
  panel is too low for what is in them.
- The transcript loads older entries by itself as you scroll up. The **Load
  older** button is gone; **Try again** shows when a page did not arrive.
- A question in **Decisions** shows the name of the agent that asks, not an id.
- The status bar takes more lines when its text is long.
- The button that folds a panel's side away has its icon again.
- The File menu reads New, Open, Recent Files, then Save and Save As.

### Button galleries, and button colours that follow the theme

- **Button Gallery** and **Icon Button Gallery** (**Demo / Utility**) are back: every button Weave has an
  icon for, with its text or as an icon alone. A dropdown picks the category, and a search field narrows
  the buttons while one types.
- The red, yellow, green and blue of button icons are the theme's own, and stand out from the button in
  every theme. They were the same four shades everywhere.
- A node can use these buttons by their label alone. An `action` also takes an `icon`, a `tone` and
  `icon_only`; icon buttons that follow each other share a line. The Python and Rust SDKs have them too.

### Folding a node

- A node or a group keeps its width when its ports fold and when it is minimized. It got narrower when
  its port names or its fields had made it wide.
- The minimize button of a node with folded ports is a circle again; its darker lower half had corners.

### Settings are kept on Windows

- Weave remembers the theme, modern look, accent colour in panels, text size, grid and trace style, grid
  snapping, auto-align, and the minimap's corner and pin. Started from the Windows desktop it kept none
  of them, nor the recent files: it looked for its settings folder only where a Unix shell names it.

### Labels in large text

- In a larger text size the labels in nodes are no longer covered by the fields beside them, and drop-downs,
  number fields and buttons get the room their text needs. Some nodes are a little wider for it.
- In the inspector and the mirrors, a label or a check box's text that is too long for the panel takes
  more lines instead of being cut off.
- The icons in menus, on tabs, in the sidebar and in the panels grow and shrink with the text size, and
  so do the tab bars and their buttons. The text size goes from 75 % to 150 %.

### Ranges with a step of 0, and arrays that are too large

- A step of 0 in **Array Range 1D**, **2D**, **ND** or **Slice Array** is an error. The 1D, 2D and slice
  nodes used 1 instead, while showing 0; the ND node asked for billions of elements, which could end
  the program.
- A step that the element type rounds to nothing (0.5 for int64) is an error instead of an array of
  one repeated number.
- Array Range ND counts down with a negative step, as the 1D and 2D nodes do.
- The nodes that make arrays stop at 100,000,000 elements with an error, as the list ranges do.
- The Step fields show four decimals and take negative numbers, to count down. Those of **Integer
  Range** and **Float Range** do too. Frequency fields no longer reach 0.

### Splitting, joining and slicing

- Added **Split Array** (**Array / Select**): cuts an array into 2 to 16 parts along an axis, evenly or
  at the positions one types ("3, 7"). Each part has an output of its own.
- Added **Join Arrays** (**Array / Create**): puts 2 to 16 arrays end to end along an axis, or stacks
  them along a new one.
- Added **Slice List** (**List / Access**): the entries from a start to a stop position, every n-th of
  them, also backwards. Negative positions count from the end.

### Charts as files, transposed tables, and tidier nodes

- A chart's right-click menu has **Copy as PNG** and **Save as PNG or SVG**, in the node, its mirror
  and the inspector. The picture shows the chart as it is now: its zoom, hidden series and theme.
- Added **Write Chart** (**Display / Chart**): wire the `chart` output of any chart node, pick a file
  and press Save. The file ending decides between PNG and SVG; size, light or dark colours and PNG
  sharpness are settings. It needs no window, so a compiled graph can save charts too.
- Added **Transpose Table** (**Table / Transform**): rows become columns and columns become rows. A
  column can name the new columns; mixed types become text, or stop with an error.
- **Get Item** has a **Key** drop-down that lists the dictionary's keys, the table's columns, or the
  list's positions. A connected `key` input still takes its place.
- Scrolling in a list, table, tree or text box in a node no longer zooms the canvas.
- Rows in nodes are evenly spaced: lines of text and check boxes take less room than drop-downs, rows
  one types in a little less, and the empty strip above the first field is gone.
- **Generic Display** is called **Value Display**. Saved graphs open as before.
- Every node has a line above its status, in the node and in its panels. A separator that would stand
  first, last or beside another one is not drawn.
- Longer forms are grouped with separators and headings, and a heading is a title followed by a line.
  Numbered rows, such as the tests of **Filter Rows**, have a heading each ("Test 1"). The lines are
  easier to see, and a collapsible section keeps its line while it is open.
- A status can have up to four lines (`lines` on a plain `display`), and the node keeps room for them.
  Array nodes show the shape and the dtype on a line each again. `docs/NODE_LAYOUT.md` has the rules.
- The glow of a computing node is again one soft comet that breathes as it goes round, as in the
  PySide version.
- The arrow buttons of a list in a node grow and shrink with the canvas zoom.
- Panel tabs carry an icon: a mirror its node's or group's, an inspector the eye, a plugin's panel its
  plugin's. Panels pinned to a sidebar show it too.
- The chart layout and drawing are a crate of their own, `weave-chart`, which needs no window.

### Calculate Column and Duration column type

- Added **Calculate Column** (**Table / Transform**): write a formula such as
  `price * amount * 1.19` or `if(b == 0, missing, a / b)` and get a new column, or replace one.
  There are functions for conditions, numbers, text, dates and durations. Mistakes are marked while
  you type, with the name you probably meant.
- Added the **Duration** column type (milliseconds, formatted as `1 d 02:03:04.5`, negative allowed)
  across tables, sorting, filtering, grouping (sum/average/median/min/max/first/last/count), joining,
  cleaning, reshaping, **Describe Table**, **Change Column Type** (Text <-> Duration), CSV Writer, and
  Excel Writer (real time span). **Table to Array** refuses Duration columns.

### Sharper node linters (L3)

- `weave-lint-rust` now checks every folder passed on the command line in one run with a single summary, follows closures written directly inside macro arguments, allows `if let Ok(..) = table.column_index(..)` existence checks, and reports a fault in a helper shared by several nodes once with all node names.
- `weave-lint` now rejects lists passed as dictionaries, validates dynamic ports on examples, ignores empty `shape_doc` values in `WL140`, and adds actionable fix hints to `WL140`, `WL170`, `WL201`–`WL203`, and `WL501`.
- Added declaration style and type rules as warnings: `WL139` (duplicate type names), `WL155` (missing `meta.icon` SVG), `WL156` (type identifiers in prose outside backticks), `WL157` (`y` input before `x`), `WL158` (0-based input name beside 1-based text), `WL159` (checkbox repeating label and text), `WL161` (status line without label `"Status"`), `WL162` (Title Case control labels and checkbox texts instead of sentence case), and `WL171` (bundled declaration missing `state.signature`).
- Added tier 2 example warnings `WL204` (validates `chart` display outputs with the strict chart reader) and `WL205` (flags error texts over 300 characters or repeating long inputs).
- Added tier 3 source warnings `WL553` (`byte as char` in messages), `WL554` (`let _ = name;` leftover variables), `WL555` (number before a fixed plural in messages), `WL556` (`allow(dead_code)` outside tests), `WL557` (a text naming a control differently from its label, also with other capitals), `WL558` (second table type outside `weave-core`), and `WL559` (duplicate type registrations across crates).
- Fixed **Slice Array**'s slice stop minimum (`-(size + 1)` instead of `-size`) so users can reverse an entire axis using the control, and aligned bundled declaration labels (`WL159`, `WL161`, `WL162`: cleared 10 duplicate checkbox labels in `text.json`, set 45 status display labels to `"Status"`, and converted the Title Case control labels and checkbox texts to sentence case, with the error texts and descriptions that name them). Status texts say `1 item`, not `1 items`.

### Cleaning, describing, and reshaping table nodes

- Added nine **Table / Transform** nodes:
  - **Rename Columns**: rename one to eight columns strictly (swaps allowed, duplicate targets error, blank pairs skipped as unfinished).
  - **Change Column Type**: convert one column to Integer, Float, True/False, Text, Date, or Date and time with error or missing handling, decimal sign, and custom true/false words.
  - **Missing Values**: fill missing cells (with a value, cell above, cell below, or average) or drop rows with any or all chosen columns missing, reporting skipped columns in the status.
  - **Remove Duplicates**: keep first, last, or no copy of repeated rows using Group key rules.
  - **Describe Table**: summarize every column with type, counts, missing, NaN, distinct values, smallest, largest, average, median, and sample standard deviation.
  - **Append Tables**: stack two to eight tables vertically by column name, preserving visible input numbers when an input is unconnected, with optional table number or name source column.
  - **Take Rows**: keep first, last, 1-based inclusive range, every n-th, or deterministic seeded random rows in original order.
  - **Pivot**: turn unique values of a column into new columns with optional calculation (default **None**, erroring on duplicate cells) and collapsible **Limits** section.
  - **Unpivot**: melt chosen columns (or all others) into `name` and `value` rows with a row limit and strict type checks.

### Group, Join Tables, Table/Array conversion nodes, and table inspection

- Added **Group** and **Join Tables** (**Table / Transform**):
  - **Group**: group by zero or more columns (empty = one group of the whole table) with up to
    eight calculations (all 11 aggregates), automatic readable result names, row-count for blank
    **Count**, and unfinished-result notes in the status.
  - **Join Tables**: join two tables on up to four pairs of columns (with per-side column
    drop-downs), all five join kinds, and a folding **Join settings** section for equal-name
    suffix and row limit (default 10 million rows).
- Added **Table to Array** and **Array to Table** (**Table / Convert**), with explicit handling
  of missing cells, exact 64-bit integers, mixed numeric promotion, True/False arrays, and
  column naming rules.
- Updated **Length**, **Is Empty**, and **Get Item** to support tables (row count, empty table,
  column lookup as a list with `None` for missing cells, and row lookup as a dictionary with
  negative indices).

### Column chooser, Select Columns, Filter Rows, and Sort Rows

- Added column-chooser support via the optional `columns_of` property on `text` and `list`
  controls (declared in `weave-declaration 2.1-draft` and validated by `weave-lint` rule
  `WL138`). Connected tables populate searchable, scrollable drop-downs showing each column's
  name and type, with an **Add all** action for lists. Saved column names stay saved when a
  table changes and are marked with a tooltip when missing from the connected table. Works in
  nodes, mirrors, and inspectors, and is visible to agents in `node.describe`.
- Added three **Table / Transform** nodes:
  - **Select Columns**: keep (reordering to match the list) or remove chosen columns; an empty
    list passes all columns through unchanged.
  - **Filter Rows**: up to eight typed tests joined by **All tests** or **Any test**, with
    `matched` and `not_matched` outputs holding every row exactly once. Unfinished tests are
    ignored with a status note instead of failing. Handles missing cells, NaN, `-0.0`/`+0.0`,
    exact 64-bit integers above 2^53 (and comparisons against fractions like `2.5`), ISO dates
    and date-times (a bare date reads as midnight), quoted **One of a list** values, and
    Unicode case-insensitive text matching (including `ß`, `İ`, and Greek final sigma).
  - **Sort Rows**: stable multi-column sort (up to four columns, ascending or descending) with
    missing cells last, NaN after all numbers, `-0.0` equal to `+0.0`, chunked cancellation
    support for large tables, and optional Unicode case-insensitive text sorting.

### Shared table type and table repairs

- Moved the native table type to `weave-core` as `weave_core::table::Table` (renaming the
  read-only trait in `weave_core::value` to `TableSource`). **Document Search** now returns the
  shared `Table`, so its results wire directly into **CSV Writer**, **Excel Writer**,
  **Table View**, and list/dictionary/array conversions without refusal. Tables from plugins or
  hosts that implement `TableSource` are converted instead of refused.
- Added shared column-name normalization (blanks become `column_1`, `column_2`, … with their
  1-based position; duplicates become `name_1`, `name_2`, … with the next free number), shared
  missing-column errors (listing up to 20 columns, then `and N more`), cheap `Arc`-shared
  row/column operations, and plan-compliant group, join, and sort key rules. **Excel Reader**
  no longer exposes `__UNNAMED__N` column names (empty headerless columns are still dropped).
- Preserved exact 64-bit integers when converting integer arrays (above 9,007,199,254,740,992)
  to and from tables, and round-tripped date and naive date-time columns through list,
  dictionary, and JSON conversions when every non-missing value in a column is an ISO date or
  naive date-time.
- Removed the redundant **Writer** setting from **Excel Writer** (all options already used
  `rust_xlsxwriter`).
- **Table View** and `node.table` now transmit missing cells as JSON `null` (distinct from `""`
  and `"null"`), display booleans as `true` and `false`, and draw missing cells as a greyed `—`
  mark while empty text cells stay blank. CSV and Excel output are unchanged.

### Port type names

- Built-in port types now read **Integer**, **Float**, **Any**, **Array**, and **Table** in
  canvas port labels, tooltips, connection errors, conversion errors, and bundled node
  descriptions and control labels (including **Multi Integer** outputs), instead of `Int`,
  `NdArray`, `Generic`, or `DataFrame`. Identifiers written in declarations, plugin manifests,
  SDKs, saved graphs, and the control API (`int`, `float`, `any`, `generic`, `ndarray`,
  `dataframe`) stay unchanged, and a display-only `type_label` field carries the shown name on
  port summaries.
- Wire conversion errors now lead with the receiving input port name (for example
  `Y: cannot make an array from a list containing text.`) instead of `List -> Array: ...`.
- **Histogram** and **Histogram Chart** **Rule** choice labels are now properly capitalized
  (**Auto**, **FD (Freedman-Diaconis)**, **Doane**, **Scott**, **Stone**, **Rice**, **Sturges**,
  **Square root**).

### Plot nodes and chart displays

- Charts (line, scatter, bar, histogram, heatmap, box, and legacy plots) now support full
  mouse interaction in the inspector, mirror panels, and canvas nodes:
  - In a panel, wheel and drag belong to the chart immediately. In a node on the canvas, wheel
    and drag stay with the canvas until you click the chart (highlighting it with a focus
    frame); clicking elsewhere, pressing Escape, or deselecting the node hands them back.
    Hover tooltips continue to work without clicking, and the field's general description
    bubble no longer covers the chart area.
  - Wheel and pinch zoom around the pointer (over X or Y axis labels, only that axis; on bar,
    histogram, and box charts, wheel, pinch, and menu zoom inside the plot zoom only the X
    axis so bars stay anchored at 0), left drag draws a zoom frame painted above bars and
    heatmaps (left to right zooms in, right to left zooms out; under 4 px is a click), middle
    drag or Shift + left drag pans (keeping the visible category count constant on category
    axes), Ctrl + left drag stretches one axis around the pressed point, double-click resets
    to the whole data, and clicking a legend entry hides or shows that series (remembered by
    name; the legend remains when everything is hidden).
  - Crosshairs are painted above bars and heatmaps. Releasing the mouse button outside the
    window or losing focus ends an active drag cleanly.
  - View state (ranges, hidden series, crosshair, tooltips, grid, legend) belongs to the node
    field and stays in sync across the node, its mirror, and the inspector. New data keeps
    user-set ranges that still overlap it and resets otherwise or when the chart kind changes.
    Category axes zoom in whole categories, log axes stay positive, zoom-out stops at 10x the
    data, and all drawing is strictly clipped to the plot area.
  - While any menu is open, a left press outside only closes the menu, a right press
    opens the menu of what is there, and chart hover, wheel, and drag stay paused until then.
  - Right-click opens Weave's menu with Tabler icons: **Reset view**, **Zoom in**, **Zoom
    out**, **Reset X axis**, **Reset Y axis**, **Show crosshair**, **Show tooltips**, **Show
    grid**, **Show legend** (when present), **Copy values at pointer**, **Copy data** (visible
    series as tab-separated text with a header row, tabs/newlines replaced by spaces, and full
    numeric precision), and **Copy as JSON** (the full JSON value).
  - Line, scatter, bar, histogram, heatmap, and box layouts cull off-screen data before layout
    (keeping one neighbour on each side for lines) and decimate large sorted line segments so
    100,000-point line zooms stay fast.

- Updated the six built-in chart nodes (**Line Chart**, **Scatter Chart**, **Bar Chart**,
  **Histogram Chart**, **Heatmap**, **Box Plot**):
  - Numeric inputs (`x`, `y`, `colour`, `values`, and **Line Chart**'s extra `y2`–`y8`) now use
    type **Array** (`ndarray`), **Bar Chart**'s `labels` stays **List**, and **Box Plot**'s
    `values` stays **Any** because groups can have different lengths. The `chart` output is now
    a **Dict** (`dict`) with a plain-English description.
  - Lists containing missing values (`null`) next to numbers now convert to **Float** arrays
    with `NaN` gaps across wires (for example `[1, null, 3]` draws a gap in **Line Chart**);
    lists with only missing values or missing values beside true/false only are still rejected
    with a clear error.
  - **Line Chart**, **Curve Fit**, **Integrate**, and **Differentiate** now put `x` before `y`
    (with required flags unchanged).
  - Chart settings (including **Line Chart**'s **Extra series**) now sit in one collapsible
    **Chart settings** section, closed at first, so an open chart node shows the section header,
    the chart, and the status. Opening or closing it syncs between node and mirror, resizes the
    node and wires cleanly, keeps the chart's size, and preserves a node a person made larger.
  - Component views now align sibling field labels in one column like ordinary node forms and
    use the shared wrapping tooltip helper.
- Added six built-in chart nodes under **Display → Chart**: **Line Chart** (`LineChart`),
  **Scatter Chart** (`ScatterChart`), **Bar Chart** (`BarChart`), **Histogram Chart**
  (`HistogramChart`), **Heatmap** (`HeatmapChart`), and **Box Plot** (`BoxChart`). Each outputs
  the same plain-JSON chart value it displays, so a later Save as Image node or plugin can
  consume it. **Line Chart** and **Bar Chart** also accept lists of lists and optional
  comma-separated **Series names**.
- Added the `chart` display format (with axes, gridlines, legend above the plot when multiple
  series are shown, colour bar aligned to the plot, hover tooltips, `null` gaps for
  `NaN`/infinite numbers, top-down heatmap rows, shortened category labels, and live dark/light
  Lace theme colours). Existing `plot` displays now draw through the same cached chart
  renderer. Charts inside nodes scale with canvas zoom, clip to the node, strip labels when
  smaller than 120×80 px, and let the mouse wheel zoom the canvas as before.
- Large datasets stay responsive and within hard limits, with status notes explaining every
  reduction or omission: lines (up to 4,000 points and 32 series, with block min/max reduction
  for heavily fragmented data), scatter clouds (4,000 points via grid pass plus deterministic
  fill), bars (up to 500 bars and 32 series), histograms (up to 1,000 bins; **Histogram** errors
  above 1,000,000 bins), heatmaps (averaged only along sides above 100 cells, preserving real
  coordinate centres), and box plots (up to 200 groups and 500 outermost outliers per group).

### Document Search

- Added **Document Search** (`DocumentSearch`, Search / Documents) in a new crate
  `crates/weave-nodes-search` behind the `search-nodes` feature (included in `full-catalog`):
  splits text documents (`txt`, `md`, code, `csv`, `json`, `html` as text) into overlapping
  passages with Markdown headings as titles and 1-based starting line numbers, tokenizes
  non-space scripts (Chinese, Japanese, Korean) with unigrams and bigrams, supports words,
  `"exact phrases"`, `-exclusions`, `All words` / `Any word`, and 18 word-ending languages
  (default English, or Off). Saves incremental tantivy indexes under `~/.weave/search-index/`
  (512 MiB LRU cap; wire-supplied `documents` stay in memory only), handles concurrent writer
  locks gracefully, and supports **Rebuild index**.
- Extracted shared file-walking, glob-filtering, encoding detection, binary check, and
  cancellation helpers into `weave_stdlib::file_scan`, reused by both **Find in Files** and
  **Document Search**.

### Science and signal nodes

- Added seven built-in 1-D nodes in `crates/weave-nodes-array`:
  - **Curve Fit** (`CurveFit`): fits straight line, polynomial (degree 1 to 10), logarithmic, exponential, power, Gaussian, and logistic models using Householder QR on scaled `x` (linear/polynomial/logarithmic) or damped least squares with data-driven starting values (nonlinear). Returns `fitted`, named `parameters`, and `r_squared`, shows the formula and R² in the status, and errors instead of returning parameters if a fit does not settle or lacks enough points.
  - **Interpolate** (`Interpolate`): nearest, linear, natural cubic spline, and shape-preserving PCHIP interpolation. Handles unsorted `x`, rejects duplicate `x` values by name, and lets out-of-range queries error (default), hold edge values, or extrapolate.
  - **Fourier Transform** (`FourierTransform`): real half-spectrum and complex full-spectrum FFT using `realfft`, with periodic None, Hann, Hamming, and Blackman windows and single-sine amplitude scaling (DC and even-length Nyquist bins not doubled).
  - **Filter Signal** (`FilterSignal`): Butterworth low-pass, high-pass, band-pass, and band-stop filters (order 1 to 8) as second-order sections, with **No delay** forward-backward filtering enabled by default and clear errors for cut-offs at/above half the sample rate or signals too short for edge padding.
  - **Find Peaks** (`FindPeaks`): detects peaks or valleys (**Find valleys instead**) with flat-top midpoints, optional smallest height, smallest distance (in samples), and linear-time prominence filtering.
  - **Integrate** (`Integrate`): trapezoid and cumulative Simpson integration (symmetric average of forward and backward quadratic estimates on interior subintervals), returning `total` and length-`n` `running` starting at `0`.
  - **Differentiate** (`Differentiate`): central differences with second-order one-sided endpoints, supporting uneven and descending `x`.

### List, Dictionary, and JSON nodes

- Added 12 built-in nodes under **List** and **Dictionary**: **Get Item** (`GetItem`),
  **Set Item** (`SetItem`), **Length** (`ItemCount`), **Sort** (`SortList`), **Filter**
  (`FilterList`), **Reverse** (`ReverseList`), **Join Lists** (`JoinLists`), **Unique**
  (`UniqueItems`), **Make Dictionary** (`MakeDictionary`), **Keys** (`DictionaryKeys`),
  **Read JSON** (`ReadJson`), and **Write JSON** (`WriteJson`).
- **Get Item** supports list positions (including `-1`), dictionary keys, and nested paths
  such as `users[0].name` (with escaped or quoted dotted keys), returning `default` when
  connected or an error listing up to five available keys. **Set Item** always returns a
  changed copy and appends when the position equals the list length.
- **Sort** is stable, compares integers and floats exactly (`NaN` last in both directions),
  supports Unicode order, **Match case**, **Numbers inside text by value**, true/false values,
  empty values last (counted in status), and **Sort by** for dictionaries (missing keys and
  nulls last). **Filter** sends incomparable entries to `rejected` and reports how many in the
  status. **Unique** preserves first-occurrence order with counts in linear time (`1` matches
  `1.0`; `true` stays distinct from `1`). **Length** counts visible characters (grapheme
  clusters), matching **Text Length**.
- **Read JSON** parses strict RFC 8259 JSON from text or UTF-8 files (with or without BOM),
  keeps key order, rejects `NaN`, `Infinity`, comments, trailing commas, and integers outside
  64 bits with line and column, enforces a 128-level nesting limit, copies plain UTF-8 runs in
  bulk, keeps error messages short with whole characters, and reports duplicate keys.
  **Write JSON** formats arrays as nested lists and tables as lists of row objects (distinguishing
  literal `"null"` strings via `Table::is_null`), fails with the offending path for unsupported
  values, and writes atomically only on **Save Now**.

### Standard text nodes

- Added ten built-in **Text** nodes in `crates/weave-stdlib`:
  - **Join Text** (`JoinText`): joins an optional list followed by `text_0`..`text_n` (0 to 16 dynamic inputs, default 2) with separator and optional skipping of empty entries.
  - **Split Text** (`SplitText`): splits by separator, line breaks (`\r\n`, `\n`, `\r`), blank space, regex, or visible characters (grapheme clusters), with max splits, trim, and drop-empty options; an empty separator errors and names Characters mode.
  - **Replace** (`ReplaceText`): plain text (keeping `$1`/`${name}` literal) or regex (expanding `$1`/`${name}`), with match case, replace all/first, replacement count, and empty-find error.
  - **Regex Match** (`RegexMatch`): linear-time regex search returning `found`, whole `matches` (with match limit and limit-reached status), and first-match capture `groups` (empty value for unmatched optional groups), sharing plain-English position-aware regex error formatting with **Find in Files**.
  - **Text Template** (`TextTemplate`): fills `{name}` placeholders (`{{`/`}}` literal) from dynamic input ports (debounced, with engine wire parking while typing) or the optional `values` dictionary (ports override dict), supporting `{x:.2f}`, `{x:,}`, and `{x:05d}`, and reporting missing names or unsupported formats.
  - **Change Case** (`ChangeCase`): Unicode-aware lower, upper (`straße` to `STRASSE`), title, sentence, camelCase, PascalCase, snake_case, kebab-case, and CONSTANT_CASE.
  - **Trim** (`TrimText`): trims both ends, start, or end by blank space or custom characters, with an option to collapse inner blank space runs.
  - **Text Length** (`TextLength`): counts visible characters (grapheme clusters), Unicode code points, UTF-8 bytes, Unicode words, or lines (empty text has 0; `"a\n"` has 1).
  - **Number to Text** (`NumberToText`): formats numbers with decimals (`-1` = as needed), thousands separator (none, comma, dot, space, apostrophe), decimal sign (dot, comma), and minimum zero-padded width, keeping 64-bit integers exact.
  - **Text to Number** (`TextToNumber`): parses text into exact 64-bit integers or floats with automatic, dot, or comma decimal sign, refusing ambiguous inputs like `"1,234"` in automatic mode, and choosing between error or no value on invalid text. Shares thousands-grouping helpers with **CSV Reader**.

### Native wire conversions and `TypeRegistry` split

- **Replaced all built-in `Cast::Host` wire conversions** so everyday wires
  work with no Python host attached: text passes unchanged to file/folder path
  inputs and converts to `dirpath_list`, `list` of text feeds `dirpath_list`,
  `dirpath_list` joins lines for `string`, `dict`/`list`/scalars validate
  unchanged as `json` (and `json` converts back to `dict`/`list`/`string`),
  `bytes` decode as UTF-8 text or byte lists, and `ndarray` converts to nested
  lists preserving exact integers and booleans. Legacy types with no built-in
  producer or consumer (images, colors, dates, regex, enum, error, tuple, set)
  are no longer connectable until a host registers casts.
- **`weave-nodes-table` now registers native `DataFrame` casts**
  (`list`/`dict`/`json`/`ndarray` <-> `dataframe`) through
  `weave_nodes_table::register_types`.
- **Plain values pass through `Generic` wires into custom types** (such as
  `file_permissions` and plugin types) so the receiving node judges them.
- **Plain-English missing-converter error**: removed `"host function"` jargon
  from the fallback error when an embedder registers `Cast::Host` with no hook.
- **Extracted `weave-core/src/types/convert.rs`** so `TypeRegistry` focuses on
  registration, lookup, and conversion queries without triggering the god-class
  structure check, and extracted shared comparison helpers into
  `weave-stdlib/src/compare.rs`.

### Sharper node linters

- `weave-lint-rust` `WL518` now traces error text through closures called in
  `compute`, tuple and struct fields, multi-hop helper functions in the same
  crate (with depth limit and cycle protection), and `#[cfg(...)]` helper
  modules. It shows humanized text (`Write Error: ...` instead of
  `"Write Error: {}"`), names the line of the normal return, and ignores
  non-error phrases such as `"Checking error: none so far"`.
- Added warning rules `WL519` (errors dropped silently by `if let Ok(..)`
  without `else`, ignored `.ok()`, `let _ =` on a `Result`, or
  `unwrap_or_default()` on a read/parse `Result`), `WL550` (returning an empty
  value or `0` while showing `"Waiting ..."` or `"Connect ..."`), and `WL551` /
  `WL192` (words from Python, NumPy, Polars, or Rust panics in node messages or
  example expected errors).
- `WL516` now ignores `.lock().unwrap()`, `.lock().expect(...)`, and
  zero-argument `.read()`/`.write()` lock unwraps. Clippy findings repeated
  across cargo targets are printed once. Types registered under multiple kinds
  list all of their kinds, and the summary counts registered nodes rather than
  `impl Kernel` blocks.
- `WL153` now also checks example titles, control texts, choice texts, and port
  descriptions (allowing `Code` nodes to mention Python as a highlighted
  language in those texts).
- Added warning rule `WL154` to report unknown fields in a declaration's `meta`
  instead of dropping them, suggesting the nearest known field name. Added
  optional `class_icon` and `subclass_icon` fields to `Meta` (omitted when
  empty so existing signatures stay unchanged).
- `weave-lint-rust` now runs `WL518`, `WL519`, `WL550`, and `WL551` through a
  single AST walk, catches `if let Ok` inside let chains, empty `Err(_)` / `_`
  match arms, waiting messages that return an earlier-initialized empty value,
  and empty dictionaries (`Value::map(...)`), ignores `"Standard error: ..."`
  and plain-English `"object is not ..."` phrases, ignores `.into_inner().unwrap()`
  on locks in `WL516`, reads node impls inside `macro_rules!` bodies, adds
  `--node-trait NAME` (determining the context parameter from the signature),
  supports justified `// weave-lint: allow(RULE) reason` comments (`WL552`),
  and promotes `WL519`, `WL550`, and `WL551` to errors in CI for built-in
  crates.
- Reworded `py_float` errors in `weave-core` to plain English, logged WASM
  cache initialization failures once in `weave-provider` while keeping nodes
  running without the cache, and reported saved-state JSON parse errors in
  `demo-kernels`.

### Logic nodes

- **Generic (`any`) outputs can now wire to typed inputs** (except `Exec` and
  `Dummy`): nodes like **If**, **Switch**, and **Default Value** can feed
  math, text, array, table, or boolean inputs directly. The engine checks and
  converts each arriving value by its own runtime type using the same rules as
  a typed wire, and fails the receiving node with a plain-English message if
  the value does not fit (for example, `Condition needs true or false, got a list.`).
- **Native conversions into `Bool`**: integers and floats convert (`0` is false,
  everything else true; `NaN` errors), and text converts only for `"true"` or
  `"false"` (case-insensitive, surrounding whitespace ignored; other text
  errors quoting at most 40 characters). Lists, dictionaries, tables, and
  arrays do not convert; use **Is Empty** for empty checks.
- **WL191 in `weave-lint`** now permits out-of-type and unknown-choice values on
  examples that specify an expected `"error"`, while keeping unknown-port and
  malformed-value checks.
- Added seven built-in **Logic** nodes in `crates/weave-stdlib`:
  - **Compare** (`Logic / Compare`): equal, not equal, less, less or equal,
    greater, and greater or equal, with exact integer-vs-float comparison (no
    precision loss past `2^53`), `NaN` equal to nothing, numeric tolerance,
    Unicode text order with optional case matching, content equality for lists
    and dictionaries, clear errors when ordering different kinds, and array
    inputs pointing to Array Logic.
  - **And / Or** and **Not** (`Logic / Boolean`): and, or, xor, nand, nor, and
    not gates taking real booleans (converted at the wire by the engine).
  - **If** and **Switch** (`Logic / Choose`): pass any value type through
    unchanged (including arrays and tables). **Switch** resizes dynamically from
    2 to 16 inputs (`value_0` to `value_n`), selects by 0-based position or
    comma-separated case names, and uses `default` when connected or fails
    with the allowed range or names. Both note that the engine still computes
    all connected inputs.
  - **Is Empty** and **Default Value** (`Logic / Check`): treat missing values,
    empty text (blank text optional, on by default), and empty lists,
    dictionaries, bytes, arrays, and tables as empty while keeping `0` and
    `false` non-empty. **Default Value** optionally replaces empty values and
    notes that it does not hide upstream errors.

### Merged duplicate nodes and Demo menu cleanup

- Removed duplicate nodes `ArrayTable`, `SimpleTextReader`, and `SimpleTextWriter`
  (no aliases or migration for saved graphs; unknown kinds still open as placeholder nodes).
- **Table View** (`TableView`) now accepts any wire and shows tables, arrays (scalar/0-D, 1-D,
  2-D, 3-D+, and complex arrays with compact number formatting), flat lists (one column, keeping
  integers above `2^53` exact), dictionaries of single values (`key` and `value` columns), and
  ragged lists/dicts (padded with empty cells), fails with a real error on unreadable values, and
  carries `ArrayTable`'s search aliases.
- **Text File Reader** (`TextFileReader`) and **Text File Writer** (`TextFileWriter`) replace
  `SimpleTextReader` and `SimpleTextWriter` and carry their search aliases. `TextFileWriter` now
  defaults **Enable Auto-Save** to off (press **Save Now** to write, clicking **Save Now** always
  writes even if the text and path are unchanged, and `0`, `0.0`, and `false` are written instead
  of becoming empty text).
- **Demo** nodes are no longer listed in **Browse Nodes** or the canvas menu; node search still
  finds them with their `Demo` category shown beside the name, and `graph.kinds` marks them with
  `"demo": true`.
- Reworded `py::int` and `py::float` errors in `weave-stdlib` to plain English naming the input
  or setting using the control's visible label (for example, `Start must be a number, got a list.`),
  sharing `value_type_name` and `type_with_article` between crates.

### Find in Files

- Rebuilt **Find in Files** on ripgrep's libraries (`ignore`, `globset`,
  `grep-searcher`, `grep-regex`, `grep-matcher`) with no external program.
  Searches files and folders recursively with text or regular expression mode
  (with size limits), whole word, match case (off by default), include and
  exclude glob patterns (`"*.rs, *.md"`), `.gitignore` and hidden-file rules
  for folders (direct files are always searched), configurable context lines,
  match limit, and file size limit.
- Outputs `matches` (list of `{file, line, column, text, match}` dictionaries
  ready for Table View, with 1-based line and character column numbers),
  `passages` (merged touching/overlapping context passages), and `summary`
  (counts, skipped reasons `binary` / `too_large` / `not_readable`,
  `unreadable_files`, and `limit_reached`).
- Supports UTF-8 (with or without BOM), UTF-16 LE/BE with BOM, and Windows-1252
  fallback; skips binary files; cuts very long lines around hits; cancels
  promptly inside large files; runs deterministically within the engine thread
  budget; and reports invalid regexes, patterns, or missing paths as node
  errors (while an empty query returns a hint and no value).

### Exact integer math and real node errors

- `ScalarMath` and `ScalarFunction` now keep 64-bit integers exact for add,
  subtract, multiply, floor divide, modulo, minimum, maximum, GCD, LCM,
  non-negative powers, abs, floor, ceil, trunc, round, and factorial. True
  divide always gives a float, booleans count as 0 or 1, and any float input
  produces a float result. When `ScalarMath.B` is not wired, a whole number in
  its field up to `2^53` takes the type of `A`; a wired `B` keeps its own type.
- Integer overflow, division by zero, invalid domains, float overflow,
  non-numeric text, and unknown operations now fail the node with a plain
  English error instead of outputting `0.0`, so downstream nodes no longer
  compute with a made-up zero. `ScalarMath` and `ScalarFunction` now use
  `number` ports, connecting to `float`, `int`, `string`, and `ndarray` inputs
  while keeping integers exact where accepted.
- `FloatToInteger`, `IntegerRange`, and `FloatRange` now fail the node on
  errors (including NaN, infinity, out-of-range integers, unknown methods, and
  a step of zero) instead of returning `0` or an empty list.

### CSV Reader and CSV Writer

- Added **CSV Reader** (`CsvReader`, Table / Read) and **CSV Writer**
  (`CsvWriter`, Table / Write) in `crates/weave-nodes-table`.
- **CSV Reader** streams delimited files in two low-memory passes with
  automatic or manual encoding (UTF-8, UTF-16 LE/BE, Windows-1252), separator
  (comma, semicolon, tab, pipe, plus Excel `sep=` directives), header row,
  decimal sign (point or comma, unambiguous thousands grouping only), line
  skipping, read-as-text, and keep-going on long rows. Whole-column typing
  preserves original text on late type changes, leading zeros, leading `+`
  integers, unsigned-exponent part numbers, oversized integers (and mixed
  float/`>2^53` integer columns), mixed `Z`/non-`Z` date-times, and ambiguous
  regional dates. It skips empty lines in multi-column files, reads quotes
  inside unquoted fields as text, distinguishes empty cells from quoted empty
  text, flags late bad bytes after valid non-ASCII UTF-8 instead of falling
  back silently, and reports detected settings, UTC notes, and warnings on
  `info` and in the node status display.
- **CSV Writer** saves tables on Save with configurable separator, encoding
  (UTF-8, UTF-8 with BOM, UTF-16 LE, Windows-1252), decimal sign, header,
  quoting, and line ending. It writes to a temporary file beside the target and
  renames it into place, rejects unencodable characters by name, keeps floats
  exact for round trips, and documents that leading `=`, `+`, `-`, or `@`
  characters are written verbatim.

### Real node errors

- Built-in array, statistics, signal, text file and Markdown Display nodes now
  fail with a real error instead of showing `Error: ...` in their status text
  and passing empty or fallback values downstream. Error messages are written
  in plain English without NumPy or Python wording and use everyday type names
  (`text`, `number`, `true/false value`, `dictionary`, `list`).
- Array, statistics and signal nodes now return no value while waiting for an
  unconnected input (or on a cancelled run) instead of emitting empty arrays
  that turned downstream nodes red; a connected empty list `[]` still produces
  an empty array.
- `ArrayReduce` now computes **Trace** over the first two axes (keeping both
  axes as size `1`, matching the node's other reductions) and reports a clear
  error for 0-D and 1-D input.
- `BasicStatistics` and `AxisStatistics` now compute **Variance** and
  **Product** when **Ignore NaN** is turned off instead of failing with a
  missing-attribute error.
- `weave-lint-rust` (WL518) now recognizes error displays inside `map_err`,
  flags error-displaying helper functions returning normal outputs, and flags
  error-text fallbacks in `unwrap_or` / `unwrap_or_else`; CI enforces WL518 as
  an error on all built-in node crates and now checks `weave-provider`.

### Markdown

- Markdown fields and displays in the window (on nodes, in the inspector, in
  panels and in mirrors) now render with Mordant through Lace: GFM tables,
  task lists and bare web-address links, footnotes, math, frontmatter cards,
  theme-coloured code blocks and lazy Mermaid diagrams. Raw HTML stays literal
  and remote images are not fetched (showing their alt text instead).
- Markdown Display's HTML output now uses Mordant instead of the `markdown`
  crate, keeping raw HTML escaped, bare web addresses as links, unclosed or
  invalid frontmatter as ordinary text, and dangerous link schemes dropped.
- Weave uses Lace 0.5.10, where Markdown that starts with a malformed `---` block no
  longer freezes the window, in the editor and in streamed text.

### Standard node names

- All 81 built-in nodes now use clean names without `Node` suffixes or unused
  library names (NumPy, Polars, Python), grouped under 13 classes (`Input`,
  `Math`, `List`, `Array`, `Statistics`, `Signal`, `Table`, `Text`, `File`,
  `Search`, `Display`, `Utility`, `Demo`) with matching class icons in Browse
  Nodes. Search aliases keep `numpy` and `polars` discoverable on the array,
  statistics, signal and table nodes. There are no aliases or migration for the
  old node kinds.
- `crates/weave-numpy` is now `crates/weave-nodes-array`,
  `plugins/weave-polars` is now `crates/weave-nodes-table`, and `weave-control`'s
  `numpy` and `polars` features are now `array-nodes` and `table-nodes`.

### Linters

- `weave-lint-rust` (tier 3) now checks built-in `Kernel` and `Hooks` nodes
  (including inside inline modules, skipping `#[cfg(test)]`), resolves their
  kinds from `entry::<T>` / `Entry::new` registrations, uses hints suited to
  each trait, and prints how many nodes it checked.
- New tier 3 warnings: `WL509` when a crate has no node implementation to check,
  and `WL518` when `compute` displays an error text and still returns a normal
  value.
- New tier 1 warnings in `weave-lint`: `WL152` catches duplicate display names
  in a node set; with `--classes weave_lint/node_classes.json`, `WL151` checks
  bundled classes and groups and `WL153` checks for `Node` suffixes or NumPy,
  Polars and Python names.
- Rust CI now runs tier 3 (`--no-clippy`) on the built-in node crates, failing
  on errors and printing warnings.

### Window and dialogs

- The window has a title bar of its own, in the theme's background: Weave's icon,
  the file's name with a dot for unsaved changes, and the window buttons.
  Compiled apps have it too.
- Save, open, load a theme, choose a path for a node, and the question about
  unsaved changes are dialogs in the window, in its theme. **System Dialog…**
  still opens the system's. On Windows, files and folders have Explorer's icons.
- Every dialog has a title bar in the panel tabs' colour, with a close button.
- A path control's `filters` now apply when browsing; `weave-gpui` ignored them.

### Plugins dialog

- Right-click the canvas and choose **Plugins**: every installed plugin with
  its version, its state and the nodes it adds; load, unload and reload; and
  the catalog, to install more. Problems are grouped by cause.
- A plugin that asks for permissions waits for an OK in the dialog, given per
  plugin and remembered in `~/.weave/grants.json`. The control API still has no
  way to give one.
- `weave-gpui` loads the plugins in `~/.weave/plugins` at start. `--no-plugins`
  turns that off.
- The catalog has Silk 0.7.2, which brings the plugins it needs along.
- **Update** in the dialog, and `plugins.install`, bring an installed plugin to
  the newest release. Before, any installed version counted as good enough and
  nothing was downloaded.
- A plugin's program is started with the shared libraries that lie beside it.
  Weave runs a copy of the program, and copied it alone: Embroider then found
  Windows' own, older ONNX Runtime, and could not embed. A program also gets
  its set's folder in `WEAVE_PLUGIN_DIR`.
- A plugin's program that cannot run can say why, and the dialog shows it: it
  answers `describe` with an `error`.
- On Windows, the copies of a Weave that has ended are removed at the next
  start, not after a week.
- Each first-party plugin shows its logo in the dialog, and its icon in the
  canvas menu: on its class under Browse Nodes, and on its nodes that name no
  icon of their own.

### Controls from plugins

- A plugin can bring a control of its own without code in Weave: it describes
  one (`view` in `weave-declaration 2.1-draft`), and Weave draws it with Lace's
  widgets, or as a drawing with handles to drag. Its values stay ordinary
  controls, so undo, wires and agents work as before, and a Weave that does not
  know the format shows the ordinary rows. See
  [`docs/PLUGIN_COMPONENTS_PLAN.md`](docs/PLUGIN_COMPONENTS_PLAN.md).
- A node, its inspector and its mirrors show a component's drag in the same
  frame, and open its sections and tabs together. Such a drag is one undo step,
  however slow, and Esc takes it back (`param.drag` in `weave-control
  1.1-draft`).
- `weave-lint` checks descriptions (WL131 to WL137). A mistake in one does not
  stop its plugin from loading.
- Such a drawing can be a graph with points to edit: drag one, double-click to
  add one, Delete or right-click to remove it. The points are the rows of an
  ordinary table control.
- `plugins/component-lab` has nine nodes to try all this on. It is not part of
  a release.

### Menus and hover

- A port lights up under the pointer, as in the PySide6 app. So do the dot in a
  node's state switch, the lower half of a half-folded node's minimize button
  and a group's configure button, whose hover colours rarely showed.
- A port without a description says its name and type on hover.
- A panel has the right-click menus of the canvas: a node's on its inspector or
  mirror panel, and a control's on its row there.
- A submenu stays open while the pointer is on its way into it. It opens after
  150 ms, another's in its place as soon, and only the entry under the pointer
  is lit.
- The bar of buttons above the canvas is gone. Its commands are in the canvas
  menu and on their keys. A message, or a plugin that waits for an OK, shows as
  a note in the bottom left corner, which can be closed.
- The canvas menu has an **Edit** submenu: Copy, Paste, Duplicate, Delete,
  Select All and the new **Invert Selection** (Ctrl+Shift+I).
- The minimap's buttons are evenly spaced at every display scaling.
- A menu opens where it fits: up or left of the click where there is no room
  below or right of it. It was cut off near the canvas's bottom.
- Typing into the canvas menu lists what it finds in the menu's place, twelve
  nodes at once under the search field, and scrolls to the others; a thin
  scrollbar shows where you are.
- The canvas's frame no longer goes out for a moment when a menu opens.
- The minimap of an empty canvas shows how much of it is in view, as it does
  with nodes. The view filled the whole map.
- Checkable menu entries have icons too. Each theme shows two dots, its main
  colour and its highlight.
- The node search has a search icon. **Plugins** has an icon and stands with
  Layouts and Styles.
- The minimap and the menus use the same names and icons: Fit View, Reset Zoom,
  Snap to Grid, Focus Selection. "Header Colour Accents in Panels" is now
  "Accent Colour in Panel".

### Canvas and themes

- `weave-gpui` shows descriptions on hover: of a control on its caption, checkbox
  or button, of a port on the port and its label, and a node's summary on its
  title.
- The add-node menu shows a node's summary on hover: under Browse Nodes, in the
  search results, and in the list a dropped wire opens.
- The first-party plugins' nodes have their header icons: 19 more Tabler icons
  in `weave/resources/node_icons`.
- A plugin can ship its own node icons in an `icons/` folder next to its
  `weave-plugin.toml`; its nodes name them as they name built-in ones. The host
  checks each file and leaves a bad one out with a warning (`WL331`). See
  `docs/WRITING_A_PLUGIN.md`.
- `weave-control 1.1` draft adds `kind.icons`, which sends those icons to a
  front end.
- `weave-gpui` has an icon: Weave's logo, in the program and its windows on
  Windows (`weave/resources/app_icon`). Up to 48 px it is the bolder favicon.
- The inspector and the panels of extensions have the background Lace gives
  its panels. They were a shade darker.
- The node selected last lies on top, and a node keeps clicks from what it
  covers: fields, ports and buttons under it are out of reach. The order is the
  view's; the graph file does not change.
- Nodes keep their fields at every zoom. They used to disappear below 55 %.
- Everything in a node scales with the canvas: icons in buttons, check boxes,
  radio buttons, the arrows of drop-downs and spin boxes, switches, sliders,
  progress bars, paddings and corners.
- Curved wires leave an output and reach an input level for longer, also when
  they are steep.
- The inspector lines its controls up in one column as a node does, spin boxes
  and progress bars fill the row, and long status text wraps. In a node it is
  cut short, with the whole text on hover.
- While a dialog is open, the wheel and the mouse do not reach the canvas.
- The Neo themes use Lace's own Neo themes for panels and controls, and
  **Styles > Themes > Modern Look** turns Lace's modern look on for any theme.
- The proxy port of a minimized node is a light grey taken from the theme. It
  was drawn near black.
- Minimap buttons that are off are readable on every theme.
- Resizing a node or a group follows grid snapping (Shift inverts it) and
  aligns to other nodes, with guides, as moving one does.
- Aligning to other nodes has its own switch, apart from grid snapping: a
  button in the minimap and **View > Auto-Align to Nodes**. It is remembered.

## 0.3.0 (2026-12-22)

### Node declarations and agent contracts

- `weave-declaration 2.0` is stable: one declaration source per node, stable
  choice tokens, computed `trigger` and `availability`, and a compact index
  from `graph.kinds`.
- `weave-node 2.0` is stable across the WIT world, the C ABI, the process
  frames and the Rust, Python, TypeScript and C SDKs.
- `weave-plugin 1.3` adds `[[port_type]]`, so plugins can declare their own
  typed handles (for example Brocart's `okf_graph`) and have them registered in
  the engine's type registry on load.
- `dirpath_list` is a built-in `weave-core` port type.
- `weave-control 1.1` draft adds `kind.describe`, `kind.preview` and
  `types.describe` (behind `WEAVE_CONTRACT_DRAFTS`), including plugin-declared
  port types, dynamic facts and shape docs.
- `weave-lint` Tier 1 and Tier 2 checks ship with `--require-docs` and
  `--run-examples`.
- All 75 bundled declarations are documented, with examples and effects; the
  documentation baseline has zero remaining gaps.

### Plugin host hardening

- Plugin host service mode, detached computes, the control channel, and
  asynchronous plugin-to-plugin RPC routing.
- Non-blocking cancel queue, bounded worker pools with FIFO events, safe
  `swap` pause/resume, multi-slot pending exchanges, explicit `"error": null`
  handling, and MCP underscore routing.

### Native agent UI

- New `crates/weave-agent-ui`: the `weave-agent-ui 1.0-draft` contract and
  native Lace surfaces (transcript, composer, decisions, run queue, agent
  body) over plugin RPC namespaces, built on **Lace-gpui v0.5.1**.

### Silk plugin decoupling

- Silk is a plugin set, not compiled into Weave: `crates/weave-silk` and the
  `weave-gpui` `silk` feature are removed, along with `WC006` and the V6 Silk
  class table.
- `weave-dev compile --target app` carries required plugin sets to
  `plugins/` beside the compiled app, with SHA-256 verification.

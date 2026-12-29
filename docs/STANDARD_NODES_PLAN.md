# Standard nodes: clean names, better nodes, sharper linters

**Date:** 2026-12-29
**Status:** all four waves are merged on the branch.
**Branch:** `standard-nodes`. Nothing here is on `main` until the owner says so.
**Read with:** [`WEAVE_LINTER_RULEBOOK.md`](WEAVE_LINTER_RULEBOOK.md),
[`DECLARATIVE_NODES.md`](DECLARATIVE_NODES.md)

---

## 1. Goals

1. Names that say what a node does. No NumPy, Polars or Python in them: none is used.
2. One node per job. Duplicates are merged.
3. The nodes a graph needs every day: logic, text, lists, CSV, search, plots.
4. Weave's own linters check the built-in nodes too, and get better from the work.

Saved graphs may break. There are no aliases for old names and no migration.

### Decisions already made

| Question | Decision |
|---|---|
| Code display | Stays on GPUI's editor with syntect and the Lace theme. |
| Markdown | Mordant, for the view and for the HTML output. |
| Search in files | ripgrep's libraries. tantivy comes as a second node, Document Search. |
| Excel | Stays on calamine and rust_xlsxwriter. |
| Errors | A node that fails returns an error. It never returns a made-up value. |
| Tables | Weave's own code, not Polars (measured, see B1). |
| Order of inputs | A node with x and y takes x first, then y. |
| Type of an input | The narrowest type that fits. Any only where a node really takes every kind of value. |
| Names of port types | Integer and Float, not Int and Number. Any, not Generic. Table, not DataFrame. |

---

## 2. Who does what

- **Workers** (Gemini Helium, one git worktree each) implement one task and report.
- **The coordinator** reviews every diff, runs the checks again, sends fixes back,
  merges into `standard-nodes`, and keeps §8 up to date.
- At most three workers at once: the machine has 32 GB of memory.

### Every task is done when

1. `cargo fmt --all --check` and `cargo clippy --all-targets --no-deps -- -D warnings`
   pass for the crates it touched.
2. The tests of those crates pass, with new tests for new behaviour.
3. All three Weave linter tiers pass on every node it touched (§3).
4. `CHANGELOG.md` says, under Unreleased, what a person will notice.
5. The report has a **Linter feedback** part (§3.3).

---

## 3. The Weave linters

### 3.1 What exists

| Tier | Tool | Checks | Built-in nodes today |
|---|---|---|---|
| 1 | `weave-lint` | declarations: ports, controls, metadata, docs | yes, in CI |
| 2 | `weave-lint --run-examples` | each example gives the stated result | yes, in CI |
| 3 | `weave-lint-rust` | a node's source: threads, prints, statics, panics | **no** |

Tier 3 only looks at `impl Compute`, the plugin SDK's trait. Built-in nodes use
`impl Kernel` and `impl Hooks`, so it reports nothing for them, without saying that it
checked nothing.

### 3.2 Improvements (task L1, then L2 and L3)

| Rule | Tier | Checks |
|---|---|---|
| coverage | 3 | `impl Kernel` and `impl Hooks` are read like `impl Compute` |
| WL509 (warning) | 3 | no node was found in the crate, so nothing was checked |
| WL518 (warning) | 3 | compute shows an error in a display and still returns a value |
| WL151 (warning) | 1 | a bundled node's class or group is not in the agreed list |
| WL152 (warning) | 1 | two nodes in a set show the same name |
| WL153 (warning) | 1 | a bundled kind ends in `Node`, or names a library it does not use |

WL151 and WL153 apply to Weave's own nodes only, behind an option. Plugins choose
their own classes. The list is data (`weave_lint/node_classes.json`), not code.

### 3.3 The feedback loop

Each worker reports, for the nodes it wrote or changed:

- **false alarms:** rule, place, and why the code is right;
- **missed problems:** a mistake found by a test, by review or by hand that a rule
  could have found;
- **unclear messages:** what it said, and what would have helped.

The coordinator adds what the review found. Everything goes into §8. Tasks L2 and L3
turn it into rules, fixes and better messages. A new rule needs one test that finds the
problem and one that leaves good code alone, and an entry in the rulebook.

---

## 4. The new names

Kinds have no `Node` suffix. A class is what you look for; a group is what you do.

### Input

| Old kind | New kind | Name | Group |
|---|---|---|---|
| BoolInputNode | BooleanInput | Boolean | Value |
| IntInputNode | IntegerInput | Integer | Value |
| FloatInputNode | FloatInput | Float | Value |
| StringInputNode | TextInput | Text | Value |
| TextBoxInputNode | TextBox | Text Box | Value |
| Constant | Constant | Constant | Value |
| MathConstantNode | MathConstant | Math Constant | Constant |
| ScientificConstantNode | ScientificConstant | Scientific Constant | Constant |
| MultiBoolOutputNode | MultiBoolean | Multi Boolean | Multiple |
| MultiIntOutputNode | MultiInteger | Multi Integer | Multiple |
| MultiFloatOutputNode | MultiFloat | Multi Float | Multiple |
| MultiTextOutputNode | MultiText | Multi Text | Multiple |

### Math and List

| Old kind | New kind | Name | Class / group |
|---|---|---|---|
| PythonArithmeticNode | ScalarMath | Math | Math / Scalar |
| PythonUnaryMathNode | ScalarFunction | Math Function | Math / Scalar |
| FloatToIntConverterNode | FloatToInteger | Float to Integer | Math / Convert |
| IntRangeListNode | IntegerRange | Integer Range | List / Create |
| FloatRangeListNode | FloatRange | Float Range | List / Create |
| TextListNode | TextList | Text List | List / Create |

### Array

| Old kind | New kind | Name | Group |
|---|---|---|---|
| NumpyArrayNode | ArrayCreate | New Array | Create |
| ListToArrayNode | ListToArray | List to Array | Create |
| NumpyRange1DNode | ArrayRange1D | Array Range 1D | Create |
| NumpyRange2DNode | ArrayRange2D | Array Range 2D | Create |
| NumpyRangeNDNode | ArrayRangeND | Array Range ND | Create |
| NumpyComplexCombinerNode | ComplexArray | Complex Array | Create |
| NumpyArithmeticNode | ArrayMath | Array Math | Math |
| NumpyUnaryMathNode | ArrayFunction | Array Function | Math |
| NumpyArrayOpsNode | ArrayOperations | Array Operations | Math |
| NumpyLinalgNode | LinearAlgebra | Linear Algebra | Math |
| NumpyLogicNode | ArrayLogic | Array Logic | Math |
| NumpyReductionNode | ArrayReduce | Reduce Array | Math |
| NumpyArraySlicerNode | ArraySlice | Slice Array | Select |
| NumpyNaNHandlerNode | CleanNaN | Clean NaN / Inf | Clean |
| NumpyIQRFilterNode | IqrFilter | IQR Filter | Clean |
| NumpyZScoreFilterNode | ZScoreFilter | Z-Score Filter | Clean |
| NumpyTableViewNode | ArrayTable | Array Table | Show |

### Statistics and Signal

| Old kind | New kind | Name | Class / group |
|---|---|---|---|
| NumpyBasicStatisticsNode | BasicStatistics | Basic Statistics | Statistics / Describe |
| NumpyAdvancedStatisticsNode | AxisStatistics | Statistics by Axis | Statistics / Describe |
| NumpyHistogramNode | Histogram | Histogram | Statistics / Distribution |
| NumpyUniqueNode | UniqueValues | Unique Values | Statistics / Distribution |
| NumpyCorrelationNode | Correlation | Correlation | Statistics / Relate |
| NumpyCovarianceNode | CovarianceMatrix | Covariance Matrix | Statistics / Relate |
| NumpyANOVANode | OneWayAnova | One-Way ANOVA | Statistics / Test |
| NumpyNormalityTestNode | NormalityTest | Normality Test | Statistics / Test |
| NumpyTTestNode | TTest | T-Test | Statistics / Test |
| NumpySignalGeneratorNode | SignalGenerator1D | Signal Generator 1D | Signal / Create |
| NumpySignalGenerator2DNode | SignalGenerator2D | Signal Generator 2D | Signal / Create |
| NumpyCrossCorrelationNode | CrossCorrelation | Cross-Correlation | Signal / Analyse |
| NumpyMovingAverageNode | MovingAverage | Moving Average | Signal / Smooth |
| NumpyRollingAggregationNode | RollingWindow | Rolling Window | Signal / Smooth |

### Table and Text

| Old kind | New kind | Name | Class / group |
|---|---|---|---|
| PolarsExcelReaderNode | ExcelReader | Excel Reader | Table / Read |
| PolarsExcelWriterNode | ExcelWriter | Excel Writer | Table / Write |
| PolarsTableViewNode | TableView | Table View | Table / Show |
| CodeInputNode | CodeInput | Code Input | Text / Code |
| CodeEditInputNode | CodeEdit | Code Edit | Text / Code |
| CodeDisplayNode | CodeDisplay | Code Display | Text / Code |
| CodeDiffNode | CodeDiff | Code Diff | Text / Code |
| MarkdownInputNode | MarkdownInput | Markdown Input | Text / Markdown |
| MarkdownEditInputNode | MarkdownEdit | Markdown Edit | Text / Markdown |
| MarkdownDisplayNode | MarkdownDisplay | Markdown Display | Text / Markdown |

### File, Search, Display, Utility, Demo

| Old kind | New kind | Name | Class / group |
|---|---|---|---|
| FilePathInputNode | FilePath | File Path | File / Path |
| FolderPathInputNode | FolderPath | Folder Path | File / Path |
| PathJoinNode | JoinPath | Join Path | File / Path |
| PathSplitNode | SplitPath | Split Path | File / Path |
| PathResolverNode | ResolvePath | Resolve Path | File / Path |
| FileNameResolverNode | FileNameParts | File Name Parts | File / Path |
| AdvancedPathNode | PathOperations | Path Operations | File / Path |
| FolderListNode | FolderList | Folder List | File / Access |
| FileSelectorNode | FileTree | File Tree | File / Access |
| FilePermissionNode | LimitPermissions | Limit Permissions | File / Access |
| TextFileLoaderNode | SimpleTextReader | Simple Text Reader | File / Text |
| TextFileSaveNode | SimpleTextWriter | Simple Text Writer | File / Text |
| AdvancedTextLoaderNode | TextFileReader | Text File Reader | File / Text |
| AdvancedTextSaverNode | TextFileWriter | Text File Writer | File / Text |
| FileKeywordSearchNode | FindInFiles | Find in Files | Search / Files |
| GenericDisplayNode | GenericDisplay | Generic Display | Display / Value |
| TypeAdapterNode | DetectType | Detect Type | Utility / Type |
| WasmFunctionNode | WasmFunction | WASM Function | Utility / WASM |
| CountdownTimerNode | CountdownTimer | Countdown Timer | Demo / Utility |
| LongRunningTaskNode | LongRunningTask | Long Running Task | Demo / Utility |
| SlowTask | SlowTask | Slow Task | Demo / Utility |
| BusyWork | BusyWork | Busy Work | Demo / Benchmark |

81 kinds. Task N2 then removes ArrayTable, SimpleTextReader and SimpleTextWriter.

### Crates and features

| Old | New |
|---|---|
| `crates/weave-numpy` | `crates/weave-nodes-array` |
| `plugins/weave-polars` | `crates/weave-nodes-table` |
| features `numpy`, `polars` | `array-nodes`, `table-nodes` |

---

## 5. Tasks

### Wave 1: the base

| Task | What | Needs |
|---|---|---|
| **L1** | Tier 3 reads built-in nodes; WL509, WL518, WL151 to WL153; tier 3 in CI | – |
| **N1** | Every name in §4, crates and features included. No change in behaviour | – |
| **M1** | Markdown nodes on Mordant, in the window and in the HTML output | – |

### Wave 2: better existing nodes

| Task | What | Needs |
|---|---|---|
| **N2** | Merge the duplicates; Demo nodes leave Browse Nodes, search still finds them | N1 |
| **A1** | Math keeps integers exact, up to 64 bits; overflow and division by zero are errors | N1 |
| **R1** | The nodes WL518 found (about 20) return an error instead of a made-up value | N1 |
| **C1** | CSV Reader and CSV Writer | N1 |
| **S1** | Find in Files on ripgrep's libraries | N1 |

**N2.** Table View shows a table or an array. Text File Reader and Writer do what the
simple ones did with their default settings.

**A1.** Two integers give an integer for add, subtract, multiply, floor divide, modulo,
minimum, maximum, GCD, LCM, and power with an exponent of zero or more. True divide
gives a float. An error in any scalar node is an error of the node, not `0.0`.

**R1.** 15 array nodes and both text writers show "Error: …" and return an empty value. So
do nodes that call the shared helper in the array crate's `math.rs`, which the rule cannot
see. They return the error. The WASM Function already does; WL518 learns to see that
(a display inside `map_err`). When no hit is left, WL518 becomes an error in CI.

Also in R1: Variance and Product fail whenever "ignore NaN" is off, with "module 'numpy'
has no attribute 'variance'". The old Python version had this fault and the recorded
samples kept it. They compute the value, and the samples for these cases are corrected.
The remaining error texts that name NumPy are reworded together with their samples.

**C1.** Reader: finds the encoding (UTF-8, UTF-16, Windows-1252), the separator
(comma, semicolon, tab, pipe), quoting, header row, decimal comma, dates and column types.
Each can be set by hand; the node shows what it found and a preview. A column with mixed
content reads as text; no value is dropped silently. Leading zeros stay text. Writer:
separator, encoding, decimal comma, header, quoting; it writes beside the target and then
moves the file into place.

**S1.** Text or regex, whole word, match case, file name patterns, respect `.gitignore`,
context lines, a limit on matches. Reads UTF-16, uses several threads within the node's
allowance, stops at once when cancelled. Gives a table (file, line, column, text) and the
passages.

### Wave 3: everyday nodes

| Task | Nodes | Class |
|---|---|---|
| **G1** | Compare, And / Or / Not, If (choose one of two values), Switch, Is Empty, Default Value | Logic |
| **T1** | Join Text, Split Text, Replace, Regex Match, Text Template, Change Case, Trim, Text Length, Number to Text, Text to Number | Text |
| **D1** | Get Item, Set Item, Length, Sort, Filter, Reverse, Join Lists, Unique, Make Dictionary, Keys, Read JSON, Write JSON | List, Dictionary |
| **G2** | Conversions on wires that can only fail today, such as text into a file input | – |
| **L2** | Linter improvements from the feedback of waves 1 and 2 | – |

If and Switch choose between values. Both inputs are still computed: the engine has no
branches that are skipped, and this plan does not add them.

Many of these nodes give a value of any type. The engine refused a wire from such an output
to a typed input, so their results could go almost nowhere. G1 changes that: the wire is
allowed, and the value is checked and converted when it arrives, as a wire of its own type
would do. Numbers and the texts "true" and "false" also become true/false; other texts are
an error.

### Wave 4: plots, tables, science

| Task | Nodes | Class |
|---|---|---|
| **P1** (done) | Line, Scatter, Bar, Histogram, Heatmap and Box Plot, drawn by Lace's charts | Display |
| **C3** (done) | Working in a chart with the mouse (zoom, move, hide a series) in node, mirror and inspector, and its right-click menu with Tabler icons. The view belongs to the node, is not saved with the graph and makes no undo step | C2 |
| **C4** (done) | After trying it out: copy a chart or save it as PNG or SVG from its menu, **Write Chart**, **Transpose Table**, a key drop-down in **Get Item**, evenly spaced rows in nodes | C3 |
| **C2** (done) | Chart nodes after the first look: inputs of type Array, output of type Dict, x before y in every node, settings in a section that folds | Display, Math |
| **B1** (done) | Shared table type, then Select Columns, Filter Rows, Sort Rows, Group, Join Tables, Table to Array, Array to Table, and the nodes to clean up, reshape and describe a table. Full plan: [TABLES_PLAN.md](TABLES_PLAN.md) | Table |
| **B1.5** (done) | Calculate Column and the type Duration, after B1 | Table |
| **T2** (done) | The names of port types in the window, in messages and in the documentation | – |
| **E1** (done) | Curve Fit, Interpolate, FFT, Filter Signal, Find Peaks, Integrate, Differentiate | Signal, Math |
| **F1** (done) | Document Search with a saved tantivy index | Search |
| **L3** (done) | Linter improvements from waves 3 and 4 | – |

**Decided for B1:** Weave's own table code. Measured with one million rows, best of five:
plain one-thread Rust filters in 11 ms, sorts in 72, groups in 11 and joins in 70; Polars
0.55 needs 3, 21, 13 and 14 ms. Polars adds about 60 MB to an app of 78 MB, about 75
libraries and over seven minutes to a clean release build.

### Later, not in this plan

- A number field that knows integers from floats. Until then a whole number typed into
  Math's B field takes the type of A (decided in A1).
- A line in the window's status bar that says how many nodes failed, and goes to the first.
- Lace 0.5.10 has the check against malformed frontmatter itself (`yaml-peg` 1.0.9 loops
  forever on an unclosed quote), so the own copy in Weave is gone.

Date and time nodes, image nodes, branches that are not computed, tables as plugin
inputs and outputs.

---

## 6. Review

For each task the coordinator

1. reads the whole diff against this plan;
2. runs the linters, tests, Clippy and format check again in the merged branch;
3. tries edge cases the tests leave out: empty input, wrong type, very large input,
   cancel, non-English text and paths;
4. sends problems back to the same worker;
5. merges, and records in §8 what the linters should have found.

After each wave: the whole workspace test, the structure check, and a look at the nodes
in the window in a dark and a light theme.

---

## 7. Risks

| Risk | Answer |
|---|---|
| N1 touches nearly everything, so parallel work conflicts | Only L1 and M1 run beside it, and neither renames |
| Tests compare with results recorded from the Python version, keyed by old names | N1 renames the keys. The recorded results stay as they are |
| Silk has a test that uses `PythonArithmeticNode` | Changed in Silk when Weave's new version is adopted there |
| New libraries bring licences and known problems | `cargo deny check` for each new one |

---

## 8. Linter feedback

| From | Kind | Rule | What | Outcome |
|---|---|---|---|---|
| coordinator | missed problem | tier 3 | Checks nothing in the built-in node crates, and does not say so | L1 |
| coordinator | missed problem | – | `PythonArithmeticNode` shows "Error: …" and returns `0.0` | L1 (WL518), A1 |
| coordinator | missed problem | – | Classes `IO` and `File I/O`, groups `File` and `Files` side by side | L1 (WL151) |
| L1 | missed problem | WL518 | An error text shown by a shared helper that compute calls | L2 |
| L1 | false alarm | WL516 | `.lock().unwrap()`: a lock only fails after an earlier panic | L2 |
| L1 | unclear | WL518 | Shows the raw template, `"Write Error: {}"` | L2 |
| L1 | unclear | all | One type registered as two kinds is reported under the first kind only | L2 |
| coordinator | missed problem | tier 3 | `weave-provider` (WASM Function) is not in the CI list | R1 |
| coordinator | false alarm | WL518 | "Checking error: none so far" (made-up case, no real hit) | L2 |
| N1 | false alarm | WL518 | WASM Function: the text is shown inside `map_err`, the error is returned | R1 |
| N1 | missed problem | WL153 | Example titles, control texts, choice texts and port texts still named libraries (68 places, fixed by N1) | L2 |
| N1 | missed problem | declarations | `class_icon` and `subclass_icon` in `meta` are dropped without a word | L2 |
| N1 | unclear | tier 3 | "N node(s)" counts `impl Kernel` blocks, not registered nodes | L2 |
| N1 | unclear | WL518 | Does not say which return it took for a normal one | L2 |
| M1 | unclear | tier 3 | Clippy findings are printed twice, once per cargo target | L2 |
| coordinator | missed problem | – | An error text from another language's library, such as "module 'numpy' has no attribute" | L2 |
| M1 | missed problem | WL518 | An error text returned as a normal output (Markdown Display's "Conversion Error") | R1 |
| A1 | missed problem | WL518 | An error text shown inside a closure (`done(...)`), or carried in a tuple before it is shown | L2 |
| A1 | missed problem | WL203 | `examples.rs` looked a node up by its type name only and did not know wired inputs | A1 |
| A1, C1 | unclear | `--update-manifest` | Writes two spaces of indent where the file has one, so every line changes | A1 |
| R1 | missed problem | WL518 | An error text that passes through two helpers before it is shown | L2 |
| R1 | missed problem | – | An error dropped without a word by `if let Ok(..)` | L2 |
| S1 | missed problem | tier 3 | Does not follow `compute` into a helper module behind `#[cfg(...)]` | L2 |
| coordinator | missed problem | – | A node whose inputs are not connected returns an empty value, so the next node fails | L2 |
| coordinator | missed problem | – | A node reports success ("Found 0 matches") when every path was unreadable | review only |
| coordinator | missed problem | – | Python's own words in an error text: "float() argument must be a string or a real number" | L2, N2 |
| N2 | missed problem | – | An error text names a control differently from its label ("Stop 0" for "Dim 0 Stop") | L3 (WL557) |
| N2 | missed problem | – | A truth test on a text input drops 0 and false (Text File Writer wrote an empty file) | Review: no reliable sign in the source |
| coordinator | missed problem | tier 3 | Sees no nodes in Craie (`impl` inside a macro) or Silk (its own node trait) | L2 |
| coordinator | false alarm | WL518, WL551 | "Standard error: 0.25", "The selected object is not on the canvas" (made-up cases) | L2 |
| G1 | false alarm | WL191 | An example that expects an error may not use a value of the wrong type | G1 |
| coordinator | missed problem | – | Merging two nodes lost what one could show: a plain list in Table View | review only |
| L2 | missed problem | tier 3 | Closures written directly in the arguments of a macro are not followed | L3 |
| L2 | unclear | WL519 | A fault in a helper that three nodes share is reported three times | L3 |
| coordinator | missed problem | – | An allowed finding needs a reason in the code (`// weave-lint: allow(WL519) …`), and unused ones are reported | L2 (WL552) |
| T1, D1 | false alarm | WL191 | Error examples with a wrong-typed value or an unknown choice | G1 |
| D1 | missed problem | WL191 | A list passes as a dictionary, and inputs of dynamic ports are not checked | L3 (WL190, WL191) |
| coordinator | missed problem | – | A loop that checks the whole rest of a text again for every character (Read JSON took 34 s) | Review, and long inputs in tests |
| coordinator | missed problem | – | An error text that repeats the whole input, one million characters long | L3 (WL205) |
| coordinator | missed problem | – | `byte as char` in an error text cuts non-English letters apart | L3 (WL553) |
| coordinator | missed problem | – | `let _ = name;` that hides a leftover variable | L3 (WL554) |
| coordinator | missed problem | – | Port types that connect but whose conversion can never run (61 pairs) | G2 |
| G2 | missed problem | `weave-lint-rust` | With several folders given, it checks only the last one and does not say so | L3 |
| coordinator | missed problem | WL551 | Python's words in a wire conversion: "float() argument must be a number" | Review |
| coordinator | missed problem | – | Text into a list input, a dictionary into a list or text input: connects and arrives unchanged, so strict nodes refuse it | Review |
| coordinator | missed problem | – | A checkbox shows its name twice, as label and as text ("Trim Parts" in Split Text) | L3 (WL159) |
| coordinator | missed problem | – | A status line without the label "Status" that the other nodes have (Logic nodes), and labels in Title Case beside labels in sentence case | L3 (WL161, WL162) |
| F1 | missed problem | – | Two crates give their own type the same type name ("DataFrame"), so nodes connect but refuse each other's value | L3 (WL139, WL559) |
| P1 | missed problem | WL191 | Example outputs of a `chart` display are not read with the strict chart reader (a node put out a chart its own reader refused) | L3 (WL204) |
| P1 | missed problem | – | "1 points": a number in front of a fixed plural | L3 (WL555) |
| coordinator | missed problem | – | Code only a test uses, kept by `cfg_attr(not(test), allow(dead_code))`: the test passes while the real path is broken | L3 (WL556) |
| coordinator | missed problem | – | A result without a limit: a node that hands the window a million bars, bins or points | Review |
| T2 | missed problem | – | Texts of bundled nodes that use a type's identifier ("DataFrame", "Generic", "int") instead of the name people read (Table, Any, Integer) | L3 (WL156) |
| owner | missed problem | – | A chart input of type Any that takes numbers only | Review |
| owner | missed problem | – | y before x in the order of the inputs | L3 (WL157) |
| C2 | wrong check | `--run-examples` | Examples ran with raw values; a real wire converts them first | Fixed in C2: examples convert like a wire |
| B1a | missed problem | – | A second table type outside weave-core, or its own reading of a table beside the shared one | L3 (WL558) |
| coordinator | missed check | – | The compiler tests (compile_m7, compile_m7_2) run in CI only; two had old names of the node suites for days | Fixed: part of the local checks |
| B1b | missed problem | WL138 (new) | A control that offers the columns of an input that is missing or not a table | Fixed in B1b |
| B1b | wrong check | `--run-examples` | Could not compare tables, and did not build the ports of dynamic table nodes | Fixed in B1b |
| coordinator | missed problem | – | A dynamic node whose ports the graph compiler cannot build; only a test in weave-dev notices it | Test in weave-dev, part of the local checks |
| B1f | missed problem | – | `meta.icon` names an icon that is not in `weave/resources/node_icons` | L3 (WL155) |
| B1b | false alarm | WL519 | `if let Ok(..) = table.column_index(..)` used only to ask whether a column exists | L3 |
| coordinator | missed problem | – | Input names that count from 0 (`table_0`) beside texts that count from 1 | L3 (WL158) |
| B1.5 | missed problem | – | A checked type and the value it stands for differ (`if(true, 1, 2.5)` is a Float but gave an Integer), and the next step crashes | Review, random test in the node |
| B1.5 | missed problem | – | A function that calls itself for every part of a typed text: a long formula overflows the stack | Review |
| B1.5 | missed problem | – | A long error text in a node is drawn over the rows below it | Fixed in the window |
| coordinator | missed problem | WL557 | Labels were renamed ("Sample rate") while error texts and descriptions kept the old capitals ("Sample Rate"), 90 places | L3 (WL557 compares capitals) |
| coordinator | wrong fix | WL162 | The proposed text made "Hz" to "hz", and "Replace With" and checkbox texts were not seen | L3 |
| coordinator | wrong check | WL557 to WL559 | Did not honour an allow comment | L3 |
| coordinator | review only | – | An error text that names a type the node does not take; row numbers in messages that start at 0 | Review |

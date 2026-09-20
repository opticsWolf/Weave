# Port casting audit — what the cast table does now that the engine applies it

> **Status: done.** All five steps of the sequence below were carried
> out on 2026-09-19 and casting is on by default. The audit is kept as
> the record of *why* each rule ended up the way it did, and the
> measurements are what the next change to the table has to argue
> against. The classification counts in the tables below are the
> originals; the two rows that moved between classes during step 5 are
> noted where they sit.

`PortType.cast_value()` had no callers. `DataFlowNode._gather_inputs`
handed `compute()` the value it got from upstream, untouched, so every
registered converter was consulted when a wire was *drawn* and never
when a value *travelled*. Switching casting on engine-wide was about
twenty lines — both `src_port.port_type` and `port.port_type` are in
scope at the gather site.

The wiring is not the work. The cast table has only ever had to answer
*"may these two ports connect?"*, and several entries were written as
connectability claims with a converter attached as an afterthought. This
document is the audit that has to come first: every rule, what it
actually returns, and whether it is a conversion or a permission.

**Method.** Each converter was applied to a canonical sample of its
source type, then to `None`, and its result tested for picklability
(multiprocess nodes pickle gathered inputs at dispatch —
`weave/node/multiprocess.py:257`). Nothing here is inferred from
reading; the table records what ran.

**Scope.** **77 rules.** The table is built at import time and depends
on what is installed — numpy, Pillow and polars each gate a block of
rules. polars was installed into the dev environment specifically so
its nine `DataFrame` rules could be measured rather than guessed at;
they are folded into the classification below and broken out in their
own section. A cast audit is per environment, and the engine change has
to behave when a rule is absent.


## Classification

| Class | Meaning | Count |
|---|---|---|
| **A — convert** | Apply the converter. It produces the value the target port promised. | 42 |
| **B — connectability only** | The rule should permit the wire and pass the value through *raw*, or be removed. The converter is not a value transform. | 11 |
| **C — convert, with a guard or a decision** | The transform is right but unsafe as written: it raises, costs I/O, loses information, or produces something that cannot cross a process boundary. | 24 |

Totals include the nine polars rules (5 / 1 / 3). The non-polars core is
37 / 10 / 21.

**As built, B is 13 and C is 22**: step 5 moved `Dict → List` and
`Dict → Tuple` out of C, for the reason recorded in *The sequence, as
executed*. The tables below keep the original classification, because
the argument for each row is what makes the table worth keeping.


## The three patterns behind class B

**`str()` of a structured value is a formatter, not a conversion.** Seven
of the eleven B rules are `lambda x: str(x)` on a dict, list, set, tuple,
ndarray or DataFrame. They produce a Python repr — `"{'x': 1}"`, `"['a', 'b']"`,
`'[[1. 2.]\n [3. 4.]]'` — which no consumer parses back. `PortType`
already carries a `formatter` field for exactly this, and these rules
duplicate it into the data path. A node with a `string` input that is fed
a list wants the list's *content* decided deliberately (join? JSON?), not
its repr.

**Two rules expand where the rest wrap.** `String → List` is
`list(s)` — characters. `DirPath → List` is `list(p.iterdir())` — the
folder's contents. Both collide with the meaning `dirpath_list` already
encodes, where a single value becomes a one-element list.
`String → List` is live in the shipped library today
(`AdvancedTextLoaderNode.text → FileKeywordSearchNode.files`): that wire
works now and would start delivering `['C', ':', '/', 'd', …]`.

**One rule silently drops half its input.** `Dict → Set` is
`set(d.keys())`.


## Engine-level findings, independent of any individual rule

**`None` is the common case and nothing handles it.** Every converter
would be handed `None` whenever upstream is unconnected, disabled, or
mid-cycle (`_gather_inputs` already flattens `DisabledMarker` to `None`).
**51 of 77 raise**; the remaining 26 fabricate a value — `'None'`,
`array(None, dtype=object)`, `QColor()`, `'null'`, `'NoneType: None'`,
an empty `DataFrame`.
The second group is the worse one. Any implementation must pass `None`
through before it reaches a converter.

**A raising converter behaves three different ways.** The gather site is
called from three places with three different error contracts:

| call site | context | effect of a raising converter |
|---|---|---|
| `weave/engine/dataflow.py:287` | inside the eval `try` | node → ERROR. Correct. |
| `weave/node/threaded.py:282` | **outside any `try`** | propagates out of `_start_worker_evaluation` with `_is_computing = True` and the eval fence held — the node strands rather than errors |
| `weave/node/multiprocess.py:221` | own `try`, logs and returns | node goes quiet, no ERROR state |

This has to be unified before casting can raise at all.

**Unpicklable results.** `QImage` and `QPixmap` do not pickle (`QColor`
does). Casting `PILImage → QImage`, `QImage → QPixmap` or
`QPixmap → QImage` at gather time turns a picklable payload into one that
fails at dispatch for any multiprocess node. `QPixmap` is additionally
main-thread-only, so producing one for a threaded node's worker is worse
than a pickle failure.

**I/O in the gather step.** `FilePath → Bytes` is `p.read_bytes()` and
`DirPath → List` is `iterdir()`. `QImage → Bytes` and `QPixmap → Bytes`
PNG-encode the whole image. All four would run on the main thread on
every evaluation.

**Inheritance and Generic are already safe.** `get_converter` returns
`(True, None)` for an upcast (`FilePath → PathBase`) and for any
`Generic` target, so those paths convert nothing and need no review.


## The table

`out(sample)` is the literal result of applying the converter to a
canonical value of the source type. `None` is what the converter does
when handed `None`.

### A — convert (37)

| source | target | out(sample) | None |
|---|---|---|---|
| Bool | Float | `1.0` | raises |
| Bool | Int | `1` | raises |
| Bool | String | `'True'` | `'None'` |
| Bytes | String | `'hi'` | raises |
| Bytes | List | `[104, 105]` | raises |
| Color | Dict | `{'r': 10, 'g': 20, 'b': 30, 'a': 255}` | raises |
| Color | List | `[10, 20, 30, 255]` | raises |
| Color | String | `'#0a141e'` | raises |
| Color | Tuple | `(10, 20, 30, 255)` | raises |
| DateTime | Float | `1789812000.0` | raises |
| DateTime | Int | `1789812000` | raises |
| DateTime | String | `'2026-09-19T12:00:00'` | raises |
| Dict | JSON | `'{"x": 1, "y": 2}'` | `'null'` |
| DirPath | dirpath_list | `['…/cast-audit-…']` | `[]` |
| DirPath | String | `'…/cast-audit-…'` | `'None'` |
| Enum | String | `'A'` | `'None'` |
| Error | Bool | `False` | `False` |
| Error | String | `'ValueError: boom'` | `'NoneType: None'` |
| FilePath | String | `'…/a.txt'` | `'None'` |
| Float | NdArray | `array(1.5)` | `array(None, …)` |
| Int | Float | `3.0` | raises |
| Int | NdArray | `array(3)` | `array(None, …)` |
| JSON | String | `'{"x": 1}'` | `None` |
| List | JSON | `'["a", "b"]'` | `'null'` |
| List | NdArray | `array(['a', 'b'], …)` | `array(None, …)` |
| List | Tuple | `('a', 'b')` | raises |
| NdArray | List | `[[1.0, 2.0], [3.0, 4.0]]` | raises |
| NdArray | Tuple | `([1.0, 2.0], [3.0, 4.0])` | raises |
| PathBase | String | `'…/cast-audit-…'` | `'None'` |
| PILImage | NdArray | `array([[[0, 0, 0, 0], …]])` | `array(None, …)` |
| QImage | PILImage | `<PIL.Image.Image RGBA 4x4>` | raises |
| Regex | String | `'\\d+'` | raises |
| String | DirPath | `WindowsPath('C:/data/in.txt')` | raises |
| String | FilePath | `WindowsPath('C:/data/in.txt')` | raises |
| String | PathBase | `WindowsPath('C:/data/in.txt')` | raises |
| Tuple | List | `['a', 'b']` | raises |
| Tuple | NdArray | `array(['a', 'b'], …)` | `array(None, …)` |

Note `Float → NdArray` and `Int → NdArray` produce **0-d arrays**
(`array(1.5)`, not `array([1.5])`). Defensible, but a consumer that
indexes the result will fail. Worth deciding explicitly.

### B — connectability only (10)

| source | target | converter | why not a conversion |
|---|---|---|---|
| String | List | `list(s)` | characters. Live in the library today; would silently change a working wire |
| String | Tuple | `tuple(s)` | same |
| DirPath | List | `list(p.iterdir())` | folder *contents*, not a wrapped path — and filesystem I/O at gather time |
| Dict | Set | `set(d.keys())` | drops every value |
| Dict | String | `str(d)` | repr, not serialization — `Dict → JSON` is the real one |
| List | String | `str(x)` | repr |
| Tuple | String | `str(x)` | repr |
| Set | String | `str(x)` | repr, and non-deterministic order |
| NdArray | String | `str(x)` | numpy's *truncated* repr — lossy for anything large |
| PILImage | String | `f"PILImage({w}×{h} {mode})"` | a description of the image |

Recommended treatment: keep the pair in the table so the wire stays
legal, set the converter to `None` so the value passes through raw. That
is a shape the registry already supports (`get_converter` returning
`(True, None)`), and it preserves today's behaviour exactly.

### C — convert, with a guard or a decision (21)

| source | target | issue | needed |
|---|---|---|---|
| String | Color | `QColor("C:/data/in.txt")` → invalid `QColor()`, no error | validity check, else refuse |
| List | Color | `QColor(*lst[:4])` raises unless 3–4 ints | shape check |
| Tuple | Color | same | shape check |
| String | DateTime | `fromisoformat` raises on any non-ISO string | error contract |
| String | Regex | `re.compile` raises on an invalid pattern | error contract |
| JSON | Dict | `json.loads` raises on malformed input | error contract |
| JSON | List | raises; also turns a dict into `list(items())` | error contract + decide |
| List | Set | unhashable elements raise; order lost | error contract |
| Set | List | non-deterministic order | decide (sort?) |
| Set | Tuple | non-deterministic order | decide (sort?) |
| Tuple | Set | unhashable elements raise | error contract |
| Enum | Int | returns **`0`** for anything that is not an int-valued Enum | silent-wrong; must refuse |
| NdArray | PILImage | `astype('uint8')` silently truncates dtype and range | document or refuse |
| FilePath | Bytes | whole-file read on every gather; `b""` when missing | cost + silent-empty |
| QImage | Bytes | PNG-encodes the whole image every gather | cost |
| QPixmap | Bytes | same | cost |
| PILImage | QImage | result not picklable | block for multiprocess |
| QPixmap | QImage | result not picklable | block for multiprocess |
| QImage | QPixmap | not picklable **and** main-thread-only | block for threaded + multiprocess |
| Dict | List | `list(d.items())` — pairs, where today the node gets the dict | decide |
| Dict | Tuple | `tuple(d.items())` — same | decide |


## The nine polars rules

Measured after installing polars into the dev environment. All nine
results pickle cleanly, so unlike the image casts these add no
multiprocess hazard. Six of the nine raise when handed `None`; the other
three fabricate (an empty `DataFrame`, or `'None'`).

| source | target | converter | out(sample) | class |
|---|---|---|---|---|
| DataFrame | List | `df.to_dicts()` | `[{'c': 1, 'd': 3}, {'c': 2, 'd': 4}]` | A |
| DataFrame | JSON | `df.write_json()` | `'[{"c":1,"d":3},{"c":2,"d":4}]'` | A |
| DataFrame | NdArray | `df.to_numpy()` | `array([[1, 3], [2, 4]])` | A |
| List | DataFrame | `pl.DataFrame(lst)` | 2×1 frame | A |
| Dict | DataFrame | `pl.DataFrame(d)` | 2×1 frame | A |
| DataFrame | String | `str(df)` | `'shape: (2, 2)\n┌─────┬─────┐…'` | **B** |
| DataFrame | Dict | `df.to_dict()` | `{'c': Series[i64], 'd': Series[i64]}` | **C** |
| JSON | DataFrame | `pl.read_json(j.encode())` | 1×1 frame | **C** |
| NdArray | DataFrame | shape-dependent lambda | 2×2 frame | **C** |

**`DataFrame → String`** is the same repr problem as the other six: it
produces polars' box-drawing pretty-print, complete with `┌─────┬─────┐`.
Nothing consumes that as data.

**`DataFrame → Dict`** leaks the library's own types. `df.to_dict()`
returns `{column: polars.Series}`, not `{column: list}` — so a node with
a plain `dict` input receives polars objects it has no reason to expect.
`df.to_dict(as_series=False)` is almost certainly what was meant; this
looks like a converter bug rather than a design choice.

**`NdArray → DataFrame`** branches on `arr.ndim == 2` and otherwise wraps
the whole array in one column. A 1-D array gives a sensible `col_0`, but
a **3-D array is silently folded into a single column of nested lists**
rather than refused. Lossy without saying so.

**`JSON → DataFrame`** raises on malformed input, like the other JSON
rules — an error-contract case, not a semantic one.

The two `pl.DataFrame(...)` constructors are more tolerant than the
canonical sample suggests: a dict of scalars becomes a one-row frame, a
list of scalars becomes a `column_0` frame, and an empty list becomes an
empty frame rather than raising. That tolerance is why they are class A.

**In practice these nine were dormant.** No node declared a `DataFrame`
port when this was measured, so none of them could be reached by a wire
and the blast-radius count below was unchanged by installing polars.

**Two of them are no longer dormant.** The `weave.plugins.polars` suite
(added 2026-09-20) has one node, a table view, whose single input is a
`DataFrame`. That makes `Dict → DataFrame` and `List → DataFrame`
reachable — both class A, both `pl.DataFrame(...)` constructors — and
takes the measured diff from 13 wires to 15.

**A third was wrong to call dormant.** `NdArray → DataFrame` needs a
node that *emits* an ndarray, not one that emits a frame, and the
bundled numpy suite has thirty of them — so that wire has been one drag
from the table view since the suite landed. The count above stands (it
measures the shipped library's existing wires, and nobody had drawn
this one yet), but the rule was live, not unreachable, and it was the
worst of the three: a 3-D array came out as a one-column frame of
nested lists that renders and scrolls and is not the data. It is fixed
in step 6 below.

The remaining six stay dormant, because the suite consumes a
`DataFrame` and nothing produces one. That still covers two class-C
rules — `DataFrame → Dict` leaking `polars.Series` and
`JSON → DataFrame` — which would wake the moment a node emits a frame.
The first is fixed in step 6 anyway; the second is left alone.

The suite is opt-in and polars is optional, so a graph in an
environment without it has no `DataFrame` port type at all and the nine
rules do not exist: 68 registry rules rather than 77.

## Blast radius on the shipped library

> **This is the estimate made before the change, not its outcome.** It
> counts every *connectable* pair, including the class-B ones that were
> then made pass-through. The measured result — 13 wires, all class A —
> is in *The sequence, as executed*.

Across the 65 registered node classes, **18 output→input type pairs are
connectable and would start converting**. Ordered by how many port pairs
each covers:

| pair | class | e.g. |
|---|---|---|
| `dict → string` | B | `FileKeywordSearchNode.results → AdvancedPathNode.filename` |
| `filepath → string` | A | `AdvancedPathNode.path_out → AdvancedPathNode.filename` |
| `list → string` | B | `TextListNode.list → AdvancedPathNode.filename` |
| `string → filepath` | A | `AdvancedTextLoaderNode.text → AdvancedTextLoaderNode.filepath` |
| `bool → string` | A | `BoolInputNode.value → AdvancedPathNode.filename` |
| `string → pathbase` | A | `AdvancedTextLoaderNode.text → AdvancedPathNode.folder` |
| `dirpath → string` | A | `FolderPathInputNode.path → AdvancedPathNode.filename` |
| `int → float` | A | `IntInputNode.value → FloatToIntConverterNode.val` |
| `bool → int` | A | `BoolInputNode.value → FileKeywordSearchNode.char_limit` |
| `pathbase → string` | A | `PathResolverNode.path_out → AdvancedPathNode.filename` |
| `bool → float` | A | `BoolInputNode.value → FloatToIntConverterNode.val` |
| `string → list` | **B** | `AdvancedTextLoaderNode.text → FileKeywordSearchNode.files` |
| `float → ndarray` | A | `FloatInputNode.value → PyQtPlotNode.X` |
| `int → ndarray` | A | `IntInputNode.value → PyQtPlotNode.X` |
| `list → ndarray` | A | `TextListNode.list → PyQtPlotNode.X` |
| `dict → list` | **C** | `FileKeywordSearchNode.results → FileKeywordSearchNode.files` |
| `dirpath → dirpath_list` | A | `FolderPathInputNode.path → FileSelectorNode.root_paths` |
| `dirpath → list` | **B** | `FolderPathInputNode.path → FileKeywordSearchNode.files` |

Fourteen of the eighteen are class A — they would simply start doing
what the wire already implied. The four that are not are the reason this
cannot be a one-commit change: `string → list` and `dirpath → list` would
silently change wires that work today.

That is what step 1 removed. All four — `dict → string`, `list →
string`, `string → list`, `dirpath → list` — became pass-through, and
`dict → list` followed them in step 5, which is why the measured diff
is 13 wires rather than 18 and why none of them changes a wire that
worked.

No Silk port type declares a cast, so the agent graph is unaffected
either way.


## The sequence, as executed

All five steps landed on 2026-09-19. What each one turned out to
involve is recorded under it.

1. **Set the class-B converters to `None`.** Pure table edit, no engine
   change, no behaviour change — it just stops those eleven rules from
   claiming to be conversions. Reviewable on its own.
2. **Unify the error contract across the three gather sites**, so a
   converter that raises puts the node in ERROR wherever it was called
   from. `threaded.py:282` needs the `try` it does not have — that is a
   latent bug today, independent of casting.
3. **Apply casts in `_gather_inputs`**, behind a flag, with `None`
   passed through before any converter runs.
4. **Resolve the class-C guards**, starting with the two silent-wrong
   ones (`Enum → Int` returning `0`, `String → Color` returning an
   invalid colour) and the three unpicklable image casts.
5. **Flip the flag on** once a graph can be diffed across it.

### What actually happened

**Step 1** (`72ca301`) turned out to be exactly the pure table edit it
promised: a `_PASS_THROUGH` sentinel at eleven sites, no engine change,
no behaviour change, because nothing called `cast_value()` yet.

**Step 2** (`3f0764c`) was the step that mattered most on its own
merits. `threaded.py` had the gather **outside any `try`**, after
`_is_computing = True` and after the eval fence was taken, so an
exception escaped into the scheduler and nothing released either — the
node was stuck for the session and the held fence stalled the undo
manager's idle wait. The multiprocess mixin caught it, logged one line
and returned, leaving the node NORMAL and still dirty: idle-looking,
producing nothing, and ready to re-run the same deterministic failure.
Both now route through `_on_worker_error`, which already did the right
things in the right order. Two neighbouring quiet returns in the
multiprocess path were made loud with them, both permanent conditions
that had left a node mute for the session.

**Step 3** (`8ca5003`) added `convert_for_port` and the `None` skip. A
converter that raises becomes a `PortCastError` naming the wire —
`JSON -> Dict: JSONDecodeError: ...` rather than `Expecting value: line
1 column 1`, which says nothing about which of a graph's wires produced
it — with the original kept as `__cause__`.

**Step 4** (`233df1c`) found that most of class C had already been
settled by step 2's error contract: a converter that raises is now
legible wherever it was called from. What was left was the part no
error contract fixes — five converters that returned a plausible wrong
answer instead of raising (`Enum -> Int` → `0`, `String -> Color` → an
invalid colour, `List/Tuple -> Color` via the wrong `QColor` overload,
`FilePath -> Bytes` → `b""` for a missing file, `NdArray -> PILImage`
truncating silently), one whose result varied between processes
(`Set -> List/Tuple` used iteration order, which for strings follows the
per-process hash seed), and three producing a value the target node
cannot use. For the last group, nodes now declare where their
`compute()` runs (`_compute_context`: main / thread / process) and the
gather site refuses a cast that would hand a QPixmap to a worker thread
or either Qt image type to a subprocess. A *directly wired* unpicklable
value is untouched: that is the author's arrangement and dispatch
already reports it.

**Step 5** resolved the last two rows the audit had left as *decide*
and then measured the diff.

`Dict -> List` and `Dict -> Tuple` **moved from class C to class B**,
joining `Dict -> Set`. There is no single right answer out of a Dict:
`items()` is lossless but silently changes what iteration yields — a
node doing `for x in value` gets keys today and `(k, v)` pairs after —
and `keys()` drops every value, which is what demoted `Dict -> Set` in
the first place. `Dict -> JSON` is the one conversion out of a Dict
that means a single thing. Class B is therefore **13** and class C
**22**. This also removed the only wire in the measurement below that
looked like a regression: the sole library consumer of a `list` fed
from a `dict` is `FileKeywordSearchNode.files`, which iterates paths.

**Step 6** (this commit) took the three class-C rules that were still
open and had a reachable or imminent failure. All three shared a shape:
handed a value outside the case their author had in mind, they returned
something plausible instead of stopping. They are now named functions
rather than lambdas, which is what let each one carry its reason.

`JSON -> List` decoded the payload and, if it was not a list, answered
`list(parsed.items())`. That is precisely the conversion `Dict -> List`
refuses to make one rule above, for the reason given there — and every
JSON *scalar* (`5`, `true`, `"hi"`, `null`) is valid JSON that the
port's own validator accepts, so the wire connected and then died on
`.items()` with an `AttributeError` naming `int`. It now delivers
arrays and refuses anything else, naming what the payload decoded to.

`DataFrame -> Dict` used `df.to_dict()`, which keeps each column as a
`polars.Series`. The one thing a Dict port promises is plain Python,
and the next hop proved it was not: `Dict -> JSON` is `json.dumps`,
which raises *Object of type Series is not JSON serializable*. Fixed
with `as_series=False`.

`NdArray -> DataFrame` tested `ndim == 2` with an `else`, so 0-d and
3-d arrays both fell into the 1-d branch — the first reaching `len()`
on an unsized object, the second producing the nested-list frame
described above. 0-d is now a 1x1 frame, 1-d and 2-d are unchanged,
and 3-d and higher refuse with the shape in the message.

Two class-C rules are left, `QImage -> Bytes` and `QPixmap -> Bytes`.
Neither is reachable by any wire: no node in the library or in either
bundled suite declares a `QImage`, `QPixmap` or `Bytes` port at all.
They stay as they are until one does.

### The measured diff

Every wire the shipped library can draw between two *different* types
for which a converter now exists — 65 node classes, 22 types produced,
23 consumed:

| source | target | before | after | out→in ports |
|---|---|---|---|---|
| Bool | Float | `True` | `1.0` | 4→8 |
| Bool | Int | `True` | `1` | 4→10 |
| Bool | String | `True` | `'True'` | 4→39 |
| DirPath | dirpath_list | `WindowsPath(...)` | `['...']` | 2→4 |
| DirPath | String | `WindowsPath(...)` | `'...'` | 2→39 |
| FilePath | String | `WindowsPath(...)` | `'...'` | 7→39 |
| Float | NdArray | `1.5` | `array(1.5)` | 8→2 |
| Int | Float | `3` | `3.0` | 6→8 |
| Int | NdArray | `3` | `array(3)` | 6→2 |
| List | NdArray | `[1, 2, 3]` | `array([1, 2, 3])` | 5→2 |
| PathBase | String | `WindowsPath(...)` | `'...'` | 1→39 |
| String | FilePath | `'alpha'` | `WindowsPath('alpha')` | 26→7 |
| String | PathBase | `'alpha'` | `WindowsPath('alpha')` | 26→3 |

Thirteen wires, and **every one is class A**: a numeric widening, a path
rendered as text, a string read as a path, or a scalar wrapped in an
array. Each is what the target port asked for and did not previously
get. Two of them fix real defects — `DirPath -> dirpath_list` is the
crash when a Folder node was wired to a Silk ToolBox, and
`String -> FilePath` is the other failing pair the validator
measurement found.

Both suites pass with casting on and with `WEAVE_PORT_CASTS=0`: 572
parent, 922 silk, each run both ways.

`WEAVE_PORT_CASTS=0` is kept deliberately. It is not a migration
setting on its way out — it is how a graph that behaves unexpectedly
gets bisected against this change without editing anything.

Step 1 was worth doing whether or not the rest happened: at the time
those eleven rules were dormant, and the next person to call `cast_value()` — in a
node, a preset loader, anywhere — gets the repr of a dict where they
expected its content.

`coerce_path_list()` (`weave/node/port_registry.py`) stays correct
throughout. It is idempotent on a list, so a port that starts being cast
loses nothing by also being coerced.

**Port validation is not a step in this sequence.** It was measured
alongside casting and is explicitly deferred — see the decision in the
addendum below. The one item pulled out of it is `model_handle`'s
`default_factory()`, a one-line fix that stands on its own.

## Addendum — port validators are DEFERRED (decision)

Casting makes a wrong-typed value right. The other half of the question
is whether the engine should instead (or also) **refuse** a value that
does not match the port's declared type, and say so at the port rather
than letting it crash somewhere inside `compute()`.

The mechanism already exists and is unused: `PortType.validator` is
declared on every port type and **is never called by the engine**. The
only caller in the repository is one Silk test.

Four measurements, to size it.

### 1. Most validators do not constrain anything

| | count |
|---|---|
| port types registered | 40 |
| accept literally anything (`lambda x: True`) | **26** |
| carry a real validator | 14 |

Of the 14 real ones, **10 are Silk types** (`agent_message`,
`file_permissions`, `mcp_servers`, `model_handle`, `silk_plan`,
`silk_role`, `silk_toolbox`, `silk_toolset`, `silk_workers`,
`toolchains`). Core and library contribute four: `DirPath`, `FilePath`,
`JSON`, `dirpath_list`.

So switching checking on would, today, check almost nothing outside
Silk. Not because it is hard — because the validators have not been
written.

### 2. Unconnected ports would light up — four types' worth

Four validators reject `None`: `DirPath`, `FilePath`, `JSON` and
`model_handle`. Since an unwired port delivers `None`, checking without
a `None` skip would put every unconnected port of those types into ERROR
at rest. This is the same guard the casting path needs, for the same
reason, and confirms it is not casting-specific.

One genuine inconsistency surfaced: **`model_handle`'s own
`default_factory()` returns `{}`, which fails `model_handle`'s own
validator.** An unwired `model_handle` port is invalid by its type's own
definition. Worth fixing regardless of any of this.

### 3. Almost nothing is actually mistyped today

Of the 41 connectable output→input pairs in the shipped library, **two
would fail validation as things stand** — and **casting fixes both**:

| pair | raw value passes? | after cast? |
|---|---|---|
| `dirpath → dirpath_list` | no | yes |
| `string → filepath` | no | yes |

And nodes are honest about what they emit. Across 59 node classes and 82
output ports, run twice — once with empty inputs, once with every input
fed a valid sample of its own declared type — there were **zero**
mismatches between a port's declared type and the value `compute()`
returned for it (67 of the 82 returned a real value on the second run;
the rest returned `None`).

### 4. Nothing calls them, so they cost nothing today

`PortType.validator` is registered on every port type and is **never
invoked by the engine**. A search of the whole codebase finds no caller;
the other matches for "validator" are unrelated (the subprocess suite
validator, Silk's agent output validator, pydantic `field_validator`s).

This matters for `FilePath` and `DirPath` in particular, whose
validators are `not p.exists() or p.is_file()` / `is_dir()` — two
**filesystem** calls. Because nothing calls them, they currently perform
**zero** disk reads. The timings below are what switching them on would
introduce, not a cost being paid now.


### Limits of this measurement

* Values are canonical samples, not values from real graphs. A node that
  misbehaves only on unusual real data would not show up here.
* Calling `compute()` with synthetic inputs exercises one branch per
  node, not all of them.
* Nodes whose names suggest writing, saving or deleting were skipped
  rather than executed (3 classes).
* polars was installed into the dev environment so the `DataFrame`
  rules could be measured; the validator figures above were re-run with
  it present. `DataFrame` has no validator of its own (it is one of the
  26 that accept anything) and no library node declares a `DataFrame`
  port, so its presence changes none of the counts in this addendum.


## DECISION: validators are deferred

**Do not implement port validation.** Neither write the missing ones nor
wire up the existing ones. Revisit only against a concrete defect.

### The reasons

1. **Nothing is mistyped.** Across 59 node classes and 82 output ports,
   run twice, there were zero mismatches between a port's declared type
   and the value it emitted. Of the 24 output ports sitting on types
   that really validate, 14 produced a live value and **all 14 passed
   their own validator**.

2. **The only two failures are casting's job.** Of 41 connectable pairs
   in the library, two fail validation — `dirpath → dirpath_list` and
   `string → filepath` — and casting fixes both. Validation would be a
   second mechanism arriving at the same two wires.

3. **Two thirds of the type system has no opinion.** 26 of 40 port types
   accept literally anything. Switching checking on would leave most
   ports unchecked regardless, so it does not deliver the property it
   appears to.

4. **It would add disk I/O where there is none.** `FilePath` and
   `DirPath` validators stat the filesystem. Per port, per evaluation,
   on the main thread: ~14 µs on a local SSD, milliseconds on a network
   path. Today that cost is zero because nothing calls them.

5. **Collection validators are O(n).** `dirpath_list` checks every
   element: 30 µs at 1 000 entries, **2.9 ms at 100 000**. On a hot
   re-evaluation path that is a real regression for large values.

6. **Filesystem validators are not even stable.** `not p.exists() or
   p.is_file()` depends on the state of the world at the instant it
   runs. The same path can validate and then fail a moment later because
   something else touched the file — a node that flickers into ERROR
   without its graph changing.

7. **Speculative validators are a liability.** Writing the 26 missing
   ones with no failing case to calibrate against produces constraints
   that will eventually reject something legitimate, with nothing to say
   which side is wrong.

8. **Casting is the change with a measured payoff.** It fixes two real
   wires, including the `Folder → Silk ToolBox` crash. Validation, on
   this evidence, fixes none.

### What is NOT deferred

**`model_handle`'s default is a genuine bug and should be fixed
independently.** `default_factory()` returns `{}`, which fails
`model_handle`'s own validator — an unwired port of that type is invalid
by its type's own definition. One line, unrelated to whether validation
is ever switched on.

### What would reopen this

* a real defect that a validator would have caught — a node shipping the
  wrong shape on a port;
* agent-authored or hot-loaded plugin suites becoming routine in real
  graphs (§19, D76/D77). Those are nodes outside the test suite's reach,
  which is the one situation where declared types are load-bearing and
  nothing else checks them.

If it is reopened, the design should be **once per graph load / suite
reload, not once per evaluation**. "This node emits the wrong shape" is
a property of the node, not of each run, so a single check when a node
enters the graph gets the whole benefit and avoids reasons 4, 5 and 6
entirely.

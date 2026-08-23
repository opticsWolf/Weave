# Weave Headless / CLI Mode Plan

**Written:** 2026-07-16 (audit of `main` @ `6a42586`)
**Status:** PLANNED — no implementation has started; this document is the basis.
**Prerequisite reading:** `REFACTOR_HANDOVER.md` (architecture state, §6 lists
"Headless execution of **canvas** save files" as the deliberately deferred item
this plan now closes).

Every claim below cites the file it was verified at. Re-verify citations
before working an item — the code moves.

---

## 0. Goal & non-goals

**Goal:** a `python -m weave` CLI that loads a graph file and executes it to
completion without a display — for batch pipelines, servers, CI, and scripted
regression runs of saved canvas graphs. Three concrete user stories:

1. *"Run this canvas file I built in the GUI, feed it these inputs, give me
   the outputs as JSON, exit non-zero if anything errored."*
2. *"Validate/inspect a graph file in CI without opening the app."*
3. *"Script a pure-engine pipeline (weave-headless format) with no Qt."*

**Non-goals (this plan):**
- No GUI launcher subcommand (the example app stays the entry point for GUI).
- No REPL / interactive mode.
- No daemon/server mode (a `run` that works cleanly is the building block if
  that's ever wanted).
- No rewrite of node authoring — existing node classes keep working unchanged;
  headless capability is additive opt-in.

---

## 1. Current state (evidence)

### What already exists (Phase-2 engine extraction)

- **Qt-free execution core:** `DataFlowCore` holds the complete dataflow
  semantics (`weave/engine/dataflow.py`); `HeadlessNode` + `connect()` +
  `run_graph()` execute graphs with zero Qt (`weave/engine/headless.py`);
  `tests/test_headless.py` asserts PySide6 is never imported.
- **Headless persistence:** `weave/engine/serializer.py` saves/loads the
  `weave-headless-1.0` JSON format (nodes + connections by uid/port name,
  class registry via `build_registry()`, structure-only fallback for unknown
  classes).
- **The widget seam is already engineered:** `DataFlowCore._gather_inputs`
  (`engine/dataflow.py:351`) falls back to `self._widget_core` — typed only
  against the Qt-free `WidgetCoreLike` protocol (`contracts.py:107`:
  `get_binding`, `get_port_value`, `bindings`, `apply_stream`, …) — for
  unconnected INPUT/BIDIRECTIONAL ports (pass 1) and INTERNAL config values
  (pass 2). **Anything satisfying the protocol can stand in for a real
  WidgetCore.** This is the single most important enabler for this plan.

### What is missing

- **No CLI at all.** The repo is run in place, no build system, no
  `[project]` table (`pyproject.toml` is tool config only) → entry point must
  be `python -m weave` (a new `weave/__main__.py`).
- **Canvas save files cannot execute headlessly** (the deferred item,
  handover §6): canvas node classes are `QGraphicsObject`s that build real
  QWidgets in `__init__` (e.g. `library/basic.py:72-94`) — they can be
  *imported* without a QApplication (module-level `PySide6` imports are
  app-free) but not *instantiated*.

### Canvas save format facts (what a headless loader gets to work with)

- Top level (`canvas/serializer.py:129-153`): `meta` (version "4.0"),
  `nodes: [{id, class, state}]`, `connections: [{source_node_id,
  target_node_id, source_port_name, target_port_name, type}]`.
- `state` = `Node.get_state()` (`node/core.py:293`: `title`, `pos`,
  `width/height`, `colors`, **`inputs`/`outputs` port lists** via
  `NodePort.get_state()`, `minimized`, `node_state` — COMPUTING/ERROR already
  coerced to NORMAL on save) **+** `BaseControlNode.get_state()`
  (`node/base.py:985`: **`widget_data`** via `WidgetCore.get_state()`, and
  `dataflow` = `manual_mode` / `disabled_behavior` / `port_defaults`).
- **`widget_data` is a flat `{binding_name: json_value}` dict**
  (`widgetcore/core.py:534`) — persisted values only for bindings whose
  policy allows it. **Binding roles (INTERNAL / BIDIRECTIONAL / INPUT /
  DISPLAY / OUTPUT) are NOT in the file** — they exist only in the class's
  `__init__` (`register_widget(...)` calls). See §3.4 for how the twin
  runtime handles this.

### compute() reality check (what a headless stand-in must provide)

Library `compute()` implementations take `inputs: Dict` and are mostly pure,
but lean on `self` for a bounded set of services (grep across
`weave/library/`):

| used by compute / its hooks | headless answer |
|---|---|
| `self.is_compute_cancelled()` | already on `HeadlessNode` (`engine/headless.py:183`) |
| `self._get_cached_value()`, port lists | already on `DataFlowCore` |
| `self._widget_core.get_port_value/push_display/apply_port_value` (e.g. `library/advanced_text_files.py:195-224`) | the `HeadlessWidgetState` stub (§3.4) |
| `self.emit_stream(...)`, `self.report_progress(...)` (streaming nodes) | shim on the twin: collect/forward synchronously (§3.6) |
| Qt widgets/scene directly (plots: `library/pyqt_theme_plot.py`; displays) | **not headless-capable** → capability gate (§3.5) + Qt fallback runtime (§3.7) |

Other verified constraints:

- `NodeRegistry` is a plain name→class map with `instantiate()`
  (`registry/core.py`); discovery is import-driven (`_discovery.py`), loud,
  and works without a QApplication.
- `ManualNode`s set `_manual_mode = True` and are **skipped** by
  `run_graph()` (`engine/headless.py:224`) — CLI needs an explicit
  `--trigger` story (§3.8).
- Multiprocess nodes already require `@staticmethod compute`
  (`plugins/numpy/nodes/*`) — trivially twin-able.
- `weave.evalcontext` imports Qt (`Signal`, `evalcontext.py:46`) — the
  engine-only CLI path must not touch it; its `idle` signal is exactly the
  quiescence hook the Qt fallback runtime needs.
- Top-level `weave/__init__.py` is PEP 562 lazy — `import weave` alone pulls
  no Qt; CLI import hygiene is enforceable by test (same pattern as
  `test_headless.py`).

---

## 2. Design: three execution tiers, one CLI

The single biggest decision: **do not pick one runtime — layer three**, each
with a crisp contract, behind one `weave run` command with
`--runtime auto|engine|twin|qt`:

| tier | input format | Qt requirement | fidelity | status |
|---|---|---|---|---|
| **A: engine** | `weave-headless-1.0` | none (PySide6 never imported) | exact (it *is* the engine) | exists; needs CLI wrapper |
| **B: twin** | canvas v4 JSON | PySide6 *importable*, **no QApplication, no display** | exact dataflow semantics; widget values come from the save file; only headless-capable node classes | **the new core work** |
| **C: qt** | canvas v4 JSON | PySide6 + offscreen QApplication (`QT_QPA_PLATFORM=offscreen`) | full — real nodes, real widgets, real scheduler/threads | new, but thin glue over existing pieces |

`--runtime auto` (default): engine format → tier A; canvas format → tier B if
every node class in the file is headless-capable, else a clear refusal that
names the offending classes and suggests `--runtime qt`.

Rationale for building **both** B and C rather than either alone:

- C alone is cheap and complete but drags a QApplication + event loop + real
  QWidgets into every batch run — fine as a compatibility path, wrong as the
  strategic answer (the whole Phase-2 engine extraction exists to avoid it).
- B alone strands every node whose compute genuinely needs Qt (plots,
  rich displays) with no way to run their graphs at all.
- C doubles as the **parity oracle** for B: the same file run through both
  runtimes must produce identical terminal outputs (§4, H5).

### 2.1 CLI surface

```
python -m weave run FILE
    [--runtime auto|engine|twin|qt]      # default auto
    [--set NODE.PORT=JSON]...            # input/widget overrides before run
    [--out NODE.PORT]...                 # outputs to report (default: all
                                         #  outputs of terminal nodes)
    [--trigger NODE]...                  # execute() these manual nodes
    [--json]                             # machine-readable result envelope
    [--save-outputs FILE]                # dump outputs dict as JSON
    [--plugin PKG]...                    # import for @register_node side effects
    [--timeout SECONDS]                  # qt runtime: quiescence deadline
    [-v | -q]                            # log level (default WARNING to keep
                                         #  stdout clean for --json)

python -m weave validate FILE            # format + class resolution + port/
                                         #  connection consistency + capability
                                         #  report; exit code communicates result
python -m weave inspect FILE [--json]    # nodes, classes, ports, connections,
                                         #  widget values, headless capability
python -m weave nodes [--plugin PKG] [--json]   # registered node classes
python -m weave convert FILE -o OUT      # canvas v4 → weave-headless-1.0
                                         #  (structure + source values; lossy,
                                         #  says so loudly)
```

- **Node addressing** (`NODE` above): saved node uid, any unambiguous uid
  prefix, or node title (error listing candidates if ambiguous).
- **Exit codes:** 0 success · 1 usage · 2 unreadable/unsupported file ·
  3 unresolved classes or capability refusal · 4 at least one node ended in
  ERROR (`last_error` reported) · 5 timeout (qt runtime).
- `--json` result envelope: `{file, runtime, outputs: {node: {port: value}},
  errors: [{node, class, error, traceback}], stats: {nodes, evaluated,
  duration_ms}}`. Non-JSON-serializable outputs are `repr()`-ed with a
  `"repr": true` marker rather than crashing the envelope.
- `weave_lint` keeps its own CLI (`python -m weave_lint`) — no merge; at most
  `weave lint` can `execv`-style delegate later. Not in scope.

### 2.2 Package layout

```
weave/
  __main__.py            # python -m weave → weave.cli.main()
  cli/
    __init__.py          # main(), arg parsing, dispatch — imports stdlib +
                         #   weave.engine only at module level (enforced by test)
    _addressing.py       # NODE.PORT resolution against a loaded graph
    run_engine.py        # tier A: weave-headless-1.0 via engine.serializer
    run_twin.py          # tier B (imports weave.engine.twin lazily)
    run_qt.py            # tier C (imports PySide6/canvas lazily, sets
                         #   QT_QPA_PLATFORM=offscreen before any Qt import)
  engine/
    canvas_graph.py      # Qt-free reader/model of the canvas v4 save format
    twin.py              # TwinNode factory + HeadlessWidgetState (tier B)
```

Everything under `weave/engine/` stays Qt-free (perf-plan ground rule 4);
`twin.py` imports node *classes* through the registry at call time — those
class modules import PySide6, which is allowed (importable ≠ QApplication),
but `twin.py` itself references no Qt names. The strict no-PySide6 guarantee
(tier A) is preserved and tested; tier B's guarantee is **no QApplication /
no display**, also tested (`QApplication.instance() is None` after a run).

---

## 3. Tier B — the twin runtime (the core new work)

### 3.1 Concept

For each canvas node entry in the file, build a `TwinNode` — a
`HeadlessNode` subclass instance that:

1. gets its **port layout from the save file** (names + datatypes are in
   `state.inputs/outputs`; this also covers dynamically-added ports, since
   the file records the layout as-saved);
2. **adopts the canvas class's `compute`** as an unbound function:
   `type(twin).compute = canvas_cls.compute` on a per-class generated twin
   subclass (so `self` is the twin). The canvas class is resolved through
   `NODE_REGISTRY.get_node_class(name)` — imported, never instantiated;
3. carries a **`HeadlessWidgetState`** as `_widget_core` (§3.4) so the
   existing `_gather_inputs` widget fallback serves saved widget values with
   zero engine changes;
4. restores dataflow metadata from the file: `node_state`
   (DISABLED/PASSTHROUGH honored — the engine already implements both),
   `disabled_behavior`, `port_defaults`, `manual_mode`.

Then execution is literally the existing `run_graph()` over the twins.
No new evaluator, no new semantics — that is the point of Phase 2's
architecture and why this plan is mostly assembly, not invention.

### 3.2 Twin class factory

`weave/engine/twin.py`:

```python
def make_twin_class(canvas_cls) -> type[TwinNode]:   # memoized per canvas_cls
    # subclass TwinNode; lift compute (and declared headless hooks, §3.5)
def build_twins(graph: CanvasGraph, registry=NODE_REGISTRY) -> list[TwinNode]:
    # instantiate per node entry, add ports from state, attach
    # HeadlessWidgetState(widget_data), restore dataflow meta, connect()
```

`ThreadedNode` / multiprocess subtleties **do not transfer**: the twin runs
`compute` synchronously on the caller's thread (batch CLI semantics — there
is no event loop to keep responsive). Cancellation still works via
`HeadlessNode`'s token. This must be documented loudly: a compute that
assumes "I'm on a worker thread" (none found in the library audit so far)
would be a capability-audit finding, not a runtime feature.

### 3.3 What the twin provides as `self` (the shim surface)

Beyond what `HeadlessNode`/`DataFlowCore` already have:

- `emit_stream(port, value)` → forward into a per-run `StreamSink`
  (collected; optionally printed live via a future `--stream` flag) **and**
  push to downstream `StreamReceiver`s synchronously if connected — mirrors
  canvas fan-out order (`contracts.py` `StreamReceiver`).
- `report_progress(fraction/str)` → log at INFO under `-v`, else drop.
- `pulse(...)`, `set_content_widget`, `patch_proxy` → **not provided.**
  These are `__init__`-time GUI calls; twins never run canvas `__init__`
  (§3.5 explains why that's safe). If a *compute* touches one, the node is
  simply not headless-capable — better a loud `AttributeError` surfaced as a
  normal compute error (ERROR state + `last_error`, engine already handles
  this) than a silent no-op shim that fakes success.
- Node metadata (`node_name`, class attrs) resolve naturally via the lifted
  class.

### 3.4 `HeadlessWidgetState` — widget values without widgets

Implements `WidgetCoreLike` (`contracts.py:107`) backed by the file's
`widget_data` dict:

- `get_port_value(name)` → saved value (deep-copied on first access so a
  mutating compute can't corrupt reruns).
- `bindings()` / `get_binding(name)` → synthesized binding records. **Roles
  are not in the file** (§1), so roles are synthesized by rule:
  - name matches a **graph input port** of the node → treat as
    BIDIRECTIONAL (pass-1 fallback eligible — matches the canvas authoring
    pattern of binding widgets to ports by port name);
  - otherwise → INTERNAL (pass-2 config value — matches the `internal_*`
    convention, e.g. `library/basic.py:86`).
  This reproduces `_gather_inputs`' visible behavior for every audited
  library node. Escape hatch for genuinely ambiguous classes: an optional
  class attribute `headless_widget_roles: ClassVar[dict[str, str]]`
  consulted first (part of the capability opt-in, §3.5). DISPLAY/OUTPUT
  persisted values are naturally inert under this rule unless they collide
  with an input-port name — the audit (H4) checks for such collisions.
- `apply_stream` / `push_display` / `apply_port_value` → write into the
  state dict + record into the run's `DisplaySink` (so `inspect`-style
  output can show what display nodes would have shown).
- `set_port_enabled`, `apply_node_palette`, `suppress_signals` → no-ops
  (pure UI affordances).
- `--set NODE.PORT=VALUE` overrides write into this state dict (or install
  a `set_output` source value when the target is an output port of a source
  node) **before** the run.

### 3.5 Capability model — explicit, audited, enforced

New class attribute on canvas node classes:

```python
headless: ClassVar[bool]          # unset = unaudited
```

- `headless = True` — audited: `compute()` (and anything it calls) touches
  only the shim surface of §3.3. Set per class during the H4 audit.
- `headless = False` — audited and genuinely GUI-bound (plots, rich
  displays). `--runtime auto` refusal names these; `--runtime qt` runs them.
- unset — treated as `False` by the twin runtime but reported as
  "unaudited" in `validate`/refusal output (distinct message: "not yet
  audited" vs "requires the GUI runtime").

Why not run canvas `__init__` to be faithful? Because it constructs QWidgets
(hard QApplication requirement) — the exact thing tier B exists to avoid.
Consequence: **instance attributes set in `__init__` and used by `compute`
don't exist on the twin.** The audit catches these; affected classes either
(a) move the constant to a class attribute, (b) derive it in `compute`, or
(c) implement the optional hook

```python
def headless_init(self) -> None: ...   # lifted onto the twin and called
                                       # after ports/state are restored
```

for real setup needs (kept Qt-free by definition; the lint rule below checks
it too). This is deliberately the *only* new authoring API.

**Enforcement (weave_lint):** new node-domain rule **WV9xx**: for classes
declaring `headless = True`, flag references inside `compute`/
`headless_init` (AST) to `PySide6.*` names, `self.scene()`, `self.pulse`,
`self.set_content_widget`, proxy/widget attributes outside the
`_widget_core` protocol surface. Heuristic, fixture-tested — same style as
WV802/WV803. It cannot prove purity; the parity test (H5) is the backstop.

### 3.6 Streams, progress, display output

- Stream frames are delivered synchronously in emit order (no 50 ms
  throttle — batch mode wants completeness, not frame-rate).
- The run result records, per node: final outputs, stream frame count (and
  frames themselves under `--json` up to a size cap), display pushes, and
  `last_error`.

### 3.7 Tier C — the offscreen Qt fallback runtime

Thin assembly of existing pieces (`cli/run_qt.py`):

1. `os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")` **before** any Qt
   import; construct `QApplication`.
2. Build a real `Canvas`, load via `GraphSerializer.load_from_file`
   (registry map from `NODE_REGISTRY`) — restore-batch semantics, post-init
   eval cascade, scheduler, threaded/multiprocess workers all behave exactly
   as in the GUI (`canvas/serializer.py:260` documents the cascade).
3. `--set` overrides via `WidgetCore.apply_port_value`; `--trigger` via
   `node.execute()`.
4. **Run to quiescence:** drive the event loop until
   `EvaluationContext.is_idle()` **and** `SceneScheduler` has no pending
   set **and** no node `_is_computing`, with a debounce (idle must hold for
   ~2 ticks — the post-init cascade re-dirties in waves) and `--timeout`
   (default 300 s) → exit 5 on expiry. Package this as a reusable
   `wait_for_quiescence(canvas, timeout)` — the GUI test suites keep
   reimplementing exactly this loop and can migrate to it later.
5. Extract `--out` values via `request_data`, tear down cleanly (worker
   drain, `app.quit()`).

Known QSettings side effect: StyleManager persists theme/workspace prefs in
`opticsWolf/Weave` (handover §5) — the qt runtime must run with
`QSettings` redirected (e.g. `QSettings.setDefaultFormat` + a temp
`-platformtheme` scope or `QT_QPA...`; simplest: set
`QSettings.setPath(...)` to a temp dir) so batch runs don't fight the open
GUI. Decide the exact mechanism during H3.

### 3.8 Manual nodes & terminal semantics

- `run_graph()` skips `_manual_mode` nodes (by design). `weave run` reports
  manual nodes that stayed unevaluated; `--trigger NODE` executes them (twin:
  `trigger()`; qt: `execute()`), in the order given, after initial
  quiescence, then re-settles.
- Default `--out` when none given: all output ports of **terminal nodes**
  (no outgoing connections). Pure side-effect terminals (file writers)
  simply report `{}` — their effect is the run itself.

---

## 4. Phases (one commit per numbered item, house rules apply)

### H1 — CLI skeleton + tier A (≈ ½ session)

1. `weave/__main__.py` + `weave/cli/` with `run/validate/inspect/nodes`
   for the **engine format only**; `--plugin`, `--set` (via
   `set_output`/`restore_state`), `--out`, `--json`, exit codes.
2. `tests/test_cli.py` (Qt-free, 12th suite): subprocess + in-process runs;
   asserts `weave.cli` module graph never imports PySide6 (same mechanism
   as `test_headless.py`); exit-code matrix; `--json` envelope golden test.

**Acceptance:** an engine-format pipeline runs end-to-end from the shell
with outputs on stdout; suite green; ruff/mypy green (add `weave/cli` to
mypy `files`).

### H2 — canvas-format reader, `inspect`/`validate`/`convert` (≈ ½ session)

1. `weave/engine/canvas_graph.py`: Qt-free parse of canvas v4 JSON into a
   structural model (nodes: class/uid/title/ports/widget_data/dataflow/
   node_state; connections). Format detection (`meta.version` vs `format`
   key) routes both `inspect` and `validate` transparently.
2. `weave convert` canvas → `weave-headless-1.0` (ports + source values;
   prints an explicit "structure-only, compute not included" notice for
   unknown classes).
3. Tests: golden canvas files (small graphs saved from the offscreen GUI,
   committed as fixtures under `tests/fixtures/`); malformed-file cases.

**Acceptance:** `validate`/`inspect` work on real save files with no Qt
import; fixtures locked in for later phases.

### H3 — tier C: offscreen Qt runtime (≈ 1 session)

1. `wait_for_quiescence(canvas, timeout)` helper + `cli/run_qt.py` per
   §3.7; `weave run --runtime qt` end-to-end incl. `--set`, `--trigger`,
   `--out`, ERROR→exit-4, timeout→exit-5, QSettings isolation.
2. Tests (`tests/test_cli_qt.py`, Qt): load fixture graphs, run, assert
   outputs; a threaded-node fixture proves worker completion is awaited; an
   ERROR fixture proves exit code 4 + `last_error` in the envelope.

**Acceptance:** *any* existing canvas save file runs from the CLI on this
machine with correct outputs — full-fidelity headless mode shipped, before
the twin work even starts. This de-risks the whole plan.

### H4 — tier B: twin runtime + capability audit (≈ 1–2 sessions, the core)

1. `HeadlessWidgetState` (§3.4) + unit tests (role synthesis rules,
   overrides, display/stream sinks, deep-copy isolation).
2. `TwinNode` + `make_twin_class` + `build_twins` (§3.2/3.3) + `run` glue
   with capability gate and refusal message; `--runtime auto` routing.
3. **Library audit commit:** walk every `weave/library` + `weave/plugins`
   node class; tag `headless = True/False`; fix the (a)/(b)/(c)-pattern
   cases from §3.5 where cheap; record the audit table in this file's §7.
   Expected from the sampled survey: primitives, math, paths, text/file,
   converters, list generators, code nodes, numpy suite → capable; plot,
   chat/markdown *display* rendering, countdown timer (QTimer-driven) →
   `False`; llm nodes → capable in principle (compute is llama_cpp-bound),
   gated on the optional dep.
4. Tests (`tests/test_twin.py`, no-QApplication asserted): fixture graphs
   run through twins; DISABLED/PASSTHROUGH/state restore; widget-fallback
   inputs; `--set` overrides; manual `--trigger`; ERROR propagation.

**Acceptance:** the golden fixtures (all-capable graphs) run under
`--runtime auto` with no QApplication; refusal path exercised for a
mixed-capability fixture.

### H5 — parity oracle + lint enforcement (≈ ½–1 session)

1. Parity test: for each all-capable fixture, run tier B and tier C and
   assert terminal outputs are equal (normalized). This is the real proof
   that twins reproduce canvas semantics.
2. weave_lint **WV9xx** (§3.5) + fixtures in `test_weave_lint.py`; run over
   the audited library to confirm zero findings.
3. Node-author guideline section: "writing headless-capable nodes" (the
   shim surface, `headless_init`, the audit checklist) — extend the
   existing guideline MDs, which are actively maintained (handover §5).

**Acceptance:** parity green; lint green; docs merged.

### H6 — polish (optional, as demand appears)

- `--stream NODE.PORT` live stdout streaming (twin runtime).
- Packaging: adopt a `[project]` table + `weave = weave.cli:main` script
  entry if the repo ever gains a build system (out of scope until then).
- `weave run --profile` (wraps the perf-harness timers for batch graphs).
- Shared-memory / parallel twin evaluation — **explicitly deferred**; the
  perf plan showed the engine at ~3 ms per 500-node settle, nowhere near
  needing it.

---

## 5. Risks & mitigations

| risk | mitigation |
|---|---|
| compute() depends on `__init__`-set instance attrs missing on the twin | audit (H4.3) + `headless_init` hook + WV9xx cannot catch dynamic cases → parity test (H5.1) is the backstop; failures surface as normal compute ERRORs, never silent |
| widget_data role ambiguity (name collision input-port vs display binding) | synthesis rule §3.4 + audit collision check + `headless_widget_roles` escape hatch |
| threaded compute assuming worker-thread context | none found in survey; audit checks; documented sync semantics |
| qt runtime quiescence detection races (post-init cascade waves) | debounced idle (hold N ticks) + scheduler-pending + `_is_computing` triple check + timeout exit code; reuse patterns proven in `test_dataflow.py`/`test_bulk_restore.py` |
| CLI import hygiene erodes over time | Qt-free assertion tests per tier (H1.2, H4.4), mypy scope extended to `weave/cli` |
| save-format drift breaks `canvas_graph.py` silently | golden fixtures are real GUI saves; `validate` gates on `meta.version`; fixture-regeneration script committed alongside |
| QSettings cross-talk with a running GUI | settings redirection in the qt runtime (§3.7), decided and tested in H3 |

---

## 6. Open decisions (need your call before H1)

1. **Command surface**: is `python -m weave` acceptable as the sole entry
   point for now (no build system → no `weave` console script), with H6
   packaging later? Plan assumes yes.
2. **`headless` attribute name** (vs `headless_capable` / `HEADLESS_OK`):
   plan assumes the short `headless: ClassVar[bool]`, consistent with the
   existing lowercase `node_class`/`node_name` metadata style.
3. **Default runtime on canvas files** — `auto` (twin, refuse if not
   fully capable) vs defaulting to `qt` (always works, heavier). Plan
   assumes `auto` with an actionable refusal, because it keeps pressure on
   the capability audit honest.
4. **Phase order**: H3 (qt runtime) before H4 (twins) as planned — value
   early, oracle first? Or twins first if the no-QApplication path is the
   urgent need?

---

## 7. Results log

Append `date / phase / evidence` entries here as work lands (audit table
from H4.3 goes here too).

# Weave Linter Rulebook

**Date:** 2026-07-18  
**Scope:** `weave_lint/` — Node (WVxxx) and Widget (WVWxxx) rule sets  
**Version:** Updated to reflect policy resolution order fix, full rule coverage

---

## How to Run

### One command: `weave lint`

```bash
weave lint path [path ...]               # or: python -m weave.lint, python -m weave lint
weave lint plugins/acme --sarif -o lint.sarif
weave lint --list-rules                  # every engine's rules
weave lint --explain WV101
```

Each file goes to the engine its nodes need, read from its AST or JSON shape:

| The file holds | Engines |
|---|---|
| Qt node classes (`ActiveNode`, `ManualNode`, `ThreadedNode`, `ThreadedManualNode`, `@register_node`) | WV (this rulebook) |
| `NodeDef` classes | WV, tier 1 (declarations), tier 3 (code) |
| `@node` functions | tier 1, tier 3 |
| a declaration JSON file | tier 1 |
| no node | none (skipped when found in a folder) |

Ruff runs once per Python file. The WV engine (`weave_lint`) is imported only when a file needs it, and the tier 1 and tier 3 path imports no Qt. Tier 1 on a Python file imports it (`--no-import` skips that; a file that fails to import is WL527).

One findings record, `{engine, file, line, col, rule, severity, plugin, kind, location, message, fix}`, printed as lines, `--json`, or `--sarif` (one SARIF 2.1.0 run, rules from every engine). The exit status is 0 when clean or info only, 1 with warnings, 2 with errors or a path not found. `--mode`, `--config`, `--baseline` and `--fix`/`--diff` apply to the WV rules. `--select` and `--ignore` take codes or prefixes for every engine.

`python -m weave_lint node` still runs and says it is an alias for one release; it keeps the options `weave lint` does not take (`--format github`, writing and pruning baselines, `--write-state-manifest`). The widget rules (`python -m weave_lint widget`) are not under `weave lint` yet.

### The WV engine on its own

```bash
cd weave
python -m weave_lint widget path/to/widget.py [path2 ...]
python -m weave_lint node path/to/node.py [path2 ...]
```

Or for both domains:
```bash
python -m weave_lint node path/to/node.py
python -m weave_lint widget path/to/widget.py
```

---

## Rule Categories

| Prefix | Domain | Description |
|---|---|---|
| **WV1xx** | Node structure | Construction, metadata, registration |
| **WV2xx** | Node ports/roles | Binding, roles, datatypes |
| **WV3xx** | Node threading/compute | Worker thread safety, streams |
| **WV4xx** | Node write pathways | WidgetCore write methods |
| **WV5xx** | Node lifecycle/state | Evaluation, cleanup, state sync |
| **WV6xx** | Node widgets/mirror | MirrorContract, display widgets |
| **WV7xx** | Node dynamic structure | Port removal, cache invalidation |
| **WV8xx** | Node style/hygiene | Artifacts, print, debug helpers |
| **WV9xx** | Node layering | Import cycles, discovery paths |
| **WVW1xx** | Widget infrastructure | Core framework usage, __init__ |
| **WVW2xx** | CompositeValueWidget | _read, _write, _notify_value_changed |
| **WVW3xx** | Widget contracts | MirrorContract declaration, clone |
| **WVW4xx** | Action widgets | Buttons, command surfaces |
| **WVW5xx** | Decorative/structural | Separators, dividers, headers |
| **WVW6xx** | Widget misc | StyleManager, artifacts, logging |
| **WVW7xx** | Context menus & proxy | QMenu, popup positioning |
| **WVW8xx** | Sizing & layout | Collapsing buttons, splitters (shared with WV605–WV607) |

The `WLxxx` rules are those of the Rust linters: `weave-lint` checks node
declarations (`WL1xx`, `WL2xx`, `WL501`–`WL504`) and `weave-lint-rust` checks
Rust kernel source (`WL509`–`WL519`, `WL550`–`WL559`). Run `weave-lint --help` or
`weave-lint-rust --help` for usage.

---

## Node Rules (WVxxx)

### WV1xx — Structure / Construction

#### WV101 — Missing @register_node
- **Severity:** Error (all modes)
- **Trigger:** Node class not decorated with `@register_node`
- **Fix:** Add `@register_node` decorator to the class
- **Why:** Only `@register_node` classes are discoverable by the node graph; an undecorated concrete node silently never appears in the palette
- **Exception:** Abstract base classes (subclassed by other nodes) are exempt

#### WV102 — Node must subclass exactly one known base class
- **Severity:** Error (strict/relaxed), Warning (loose)
- **Trigger:** Node subclasses none or multiple of `ActiveNode`, `ManualNode`, `ThreadedNode`, `ThreadedManualNode`
- **Fix:** Ensure exactly one base from `NODE_BASES`; subclassing a project-local base that resolves to one of these is fine
- **Why:** These bases provide incompatible evaluation machinery

#### WV103 — Missing required ClassVar metadata
- **Severity:** Error (strict), Warning (relaxed), Info (loose)
- **Trigger:** Node missing one or more of: `node_class`, `node_subclass`, `node_name`, `node_description`, `node_tags`, `node_icon`, `vertical_size_policy`
- **Fix:** Add all required ClassVar metadata
- **Why:** Metadata drives palette grouping, search, and layout; missing fields yield an unsearchable, mis-sized node
- **Note:** Inherited metadata counts (checked via `effective_classvars()`)

#### WV104 — ClassVar annotation should use documented form
- **Severity:** Warning (strict), Off (relaxed/loose)
- **Trigger:** ClassVar annotation differs from documented `Optional[...]` form
- **Fix:** Use documented annotation: `ClassVar[str]`, `ClassVar[Optional[str]]`, etc.
- **Why:** Consistent annotation forms keep metadata block tooling-friendly
- **Auto-fixable:** Yes — `--fix` rewrites to documented form

| ClassVar | Documented annotation |
|---|---|
| `node_class` | `ClassVar[str]` |
| `node_subclass` | `ClassVar[str]` |
| `node_name` | `ClassVar[Optional[str]]` |
| `node_description` | `ClassVar[Optional[str]]` |
| `node_tags` | `ClassVar[Optional[List[str]]]` |
| `node_icon` | `ClassVar[Optional[str]]` |
| `vertical_size_policy` | `ClassVar[VerticalSizePolicy]` |

#### WV105 — Node icon stem has no matching SVG
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `node_icon` / `node_class_icon` / `node_subclass_icon` value has no `<stem>.svg` in `weave/resources/node_icons/`
- **Fix:** Ensure the icon SVG exists, or use a `:/` Qt resource path
- **Why:** Nodes without icons render without any icon (not even the default)
- **Skipped:** Classes that override `node_icon_path` (dynamic resolution)

### WV1xx — Construction Recipe (WV111–WV120)

#### WV111 — super().__init__() must be the first statement
- **Severity:** Error (all modes)
- **Trigger:** `__init__` does not call `super().__init__()` as its first statement
- **Fix:** Move `super().__init__()` to the first statement of `__init__`
- **Why:** `super().__init__()` wires up ports, the proxy, and signals; running any node code before it touches half-initialised state

#### WV112 — WidgetCore.set_node(self) not called in __init__
- **Severity:** Error (all modes)
- **Trigger:** `__init__` never calls `_widget_core.set_node(self)`
- **Fix:** Add `self._widget_core.set_node(self)` after WidgetCore construction
- **Why:** WidgetCore needs a back-reference to its node to route port values; without it the widgets are inert
- **Note:** Inherited `__init__` calls count (checked via `effective_init_call_tails()`)

#### WV113 — set_content_widget() not called in __init__
- **Severity:** Error (all modes)
- **Trigger:** `__init__` never calls `set_content_widget()`
- **Fix:** Add `self.set_content_widget(self._widget_core)` in `__init__`
- **Why:** `set_content_widget()` mounts the WidgetCore into the node body; skip it and the node renders empty

#### WV114 — patch_proxy() not called in __init__
- **Severity:** Error (strict), Off (relaxed/loose)
- **Trigger:** `__init__` never calls `_widget_core.patch_proxy()`
- **Fix:** Add `self._widget_core.patch_proxy()` in `__init__`
- **Why:** `patch_proxy()` finalises the QGraphicsProxyWidget embedding
- **Note:** Strict-only; some reference nodes deliberately omit it

#### WV115 — refresh_widget_palettes() not called in __init__
- **Severity:** Warning (strict), Off (relaxed/loose)
- **Trigger:** `__init__` never calls `_widget_core.refresh_widget_palettes()`
- **Fix:** Add `self._widget_core.refresh_widget_palettes()` in `__init__`
- **Why:** Applies the active theme to freshly built widgets; without it new nodes ignore the current theme until the next theme switch

#### WV116 — on_ui_change() not called at end of __init__
- **Severity:** Warning (strict), Off (relaxed/loose)
- **Trigger:** `__init__` never calls `self.on_ui_change()`
- **Fix:** Add `self.on_ui_change()` at the end of `__init__`
- **Why:** The initial `on_ui_change()` performs the first structural sync so the graph sees the node's ports; without it the node may not evaluate until the first manual UI change

#### WV117 — Manual wiring of value_changed / port_value_written
- **Severity:** Error (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** Node manually calls `.connect()` on `value_changed` or `port_value_written`
- **Fix:** Remove manual `.connect()` calls; WidgetCore auto-connects `_dispatch_user_edit` and `_dispatch_programmatic_write`
- **Why:** Manual wiring causes double dispatch — the edit/trigger fires twice per user action

#### WV118 — Rapid-typer widget registered without debounced() policy
- **Severity:** Warning (strict), Info (relaxed), Off (loose)
- **Trigger:** `QLineEdit`, `QTextEdit`, or `QPlainTextEdit` registered as INTERNAL/INPUT/BIDIRECTIONAL without `policy=debounced(...)`
- **Fix:** Add `policy=debounced(300)` (or appropriate ms) to `register_widget()`
- **Why:** These widgets emit on every keystroke; without debouncing each character triggers a graph evaluation

#### WV119 — DISPLAY widget given a non-transient binding policy
- **Severity:** Warning (strict/relaxed), Off (loose)
- **Trigger:** DISPLAY widget has explicit policy other than `TRANSIENT` or `STREAM_ONLY`
- **Fix:** Remove explicit policy (defaults to TRANSIENT) or use `STREAM_ONLY` for streamed values
- **Why:** DISPLAY widgets are cosmetic — never persisted, never evaluated; a non-transient policy makes the framework treat a display as stateful

#### WV120 — __init__ should accept and forward **kwargs to super()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `__init__` does not accept `**kwargs` or does not forward them to `super().__init__(**kwargs)`
- **Fix:** Use `def __init__(self, ..., **kwargs)` and forward: `super().__init__(..., **kwargs)`
- **Why:** The construction recipe requires kwargs forwarding; dropping them breaks deserialisation and future base-class parameters

### WV2xx — Ports / Roles

#### WV201 — INTERNAL widget must not also create a graph port
- **Severity:** Error (all modes)
- **Trigger:** INTERNAL widget shares a name with an `add_input()` call
- **Fix:** Remove the `add_input()` call; INTERNAL widgets are auto-gathered into compute()'s inputs
- **Why:** Duplicate, conflicting port for the same name

#### WV202 — INPUT/BIDIRECTIONAL widget without a matching add_input()
- **Severity:** Error (strict/relaxed), Info (loose)
- **Trigger:** Widget registered as INPUT or BIDIRECTIONAL has no matching `add_input()`
- **Fix:** Add `add_input()` for the widget's name
- **Why:** The port never exists; upstream connections cannot be made

#### WV203 — DISPLAY widget must not create a graph input port
- **Severity:** Error (strict/relaxed), Warning (loose)
- **Trigger:** DISPLAY widget backs a graph input (shares name with `add_input()`)
- **Fix:** Remove the `add_input()` or change the widget role
- **Why:** DISPLAY widgets are never persisted and never reach compute(); backing a graph input means the input value is silently dropped
- **Exception:** Sharing a name with an `add_output()` is the legitimate "cosmetic mirror of an output port" pattern

#### WV204 — Unknown or non-lowercase datatype identifier
- **Severity:** Warning (strict), Info (relaxed), Off (loose)
- **Trigger:** Datatype is not lowercase or is not a known registry identifier
- **Fix:** Use lowercase from the datatype registry (§4.2 of guidelines)
- **Why:** Unknown identifiers connect to anything or nothing; type-checking fails at connection time
- **Note:** `EXAMPLE_EXTRA_DATATYPES` (`str`, `any`) are tolerated in non-error modes
- **Note:** the known set also includes every type the project registers via `PortRegistry.register()` (the same index WV206 uses), so a plugin's own port types are known identifiers rather than permanent findings. Only available on a directory lint, where the registering module is part of the run

#### WV205 — Duplicate graph port name
- **Severity:** Error (strict/relaxed), Warning (loose)
- **Trigger:** Same port name added twice on the same side (input or output) on the same code path
- **Fix:** Use unique names; branch-exclusive declarations in dynamic nodes are not duplicates
- **Why:** Two ports with the same name on the same side collide; the second silently shadows the first

#### WV206 — Datatype refers to a custom type never registered in the project
- **Severity:** Warning (strict), Info (relaxed), Off (loose)
- **Trigger:** Datatype is not a builtin and is never registered via `PortRegistry.register()` anywhere in the project
- **Fix:** Register custom types in plugin init (§16.3)
- **Why:** The port will not type-check; custom types must be known to the registry

#### WV207 — Ports on one side look the same once a squeezed node elides them
- **Severity:** Info (strict/relaxed), Off (loose)
- **Trigger:** Two co-reachable ports on the same side whose names share their first `label_min_chars` (6) characters, e.g. `wavelength_min` / `wavelength_max` (both `wavele…`)
- **Fix:** Make the names differ early (`min_wavelength` / `max_wavelength`)
- **Why:** A squeezed node elides port labels to that prefix (§4.3); the two then read the same and only the tooltip tells them apart
- **Note:** Only co-reachable declarations are compared, as for WV205; an input and an output may share a prefix

### WV3xx — Threading / Compute

#### WV301 — Qt / WidgetCore / widget access inside compute()
- **Severity:** Error (all modes) — **heuristic**
- **Trigger:** `compute()` accesses `self._widget_core`, Qt widget attributes, or other tracked widget handles
- **Fix:** Read everything from the `inputs` dict; push UI updates via signals or `on_evaluate_finished()`
- **Why:** `compute()` runs on a worker thread. Touching Qt widgets or WidgetCore from it is a data race that crashes unpredictably

#### WV302 — compute() must return a dict
- **Severity:** Error (all modes)
- **Trigger:** `compute()` returns a non-dict (list, tuple, set, constant) or has a bare `return`
- **Fix:** Return a dict keyed by output port name
- **Why:** The evaluator maps `compute()`'s return dict onto output ports by key; returning a non-dict means downstream nodes receive nothing

#### WV303 — compute() should check is_compute_cancelled()
- **Severity:** Warning (strict), Info (relaxed/loose)
- **Trigger:** `compute()` never calls `is_compute_cancelled()`
- **Fix:** Add `if self.is_compute_cancelled(): return {...}` at chunk boundaries
- **Why:** Long compute loops should poll for cancellation so the node stops promptly when inputs change or the graph is torn down

#### WV304 — compute() returns dict keys that do not match declared output ports
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `compute()` returns keys not in declared output ports or OUTPUT-role widgets
- **Fix:** Make the key match an `add_output()` name
- **Why:** A return-dict key that is not a declared output port is dropped silently — almost always a typo
- **Exception:** `_sync_dims` and keys starting with `_` are accepted

#### WV311 — on_upstream_stream() override must delegate unhandled ports to super()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `on_upstream_stream()` override never calls `super().on_upstream_stream()`
- **Fix:** Call `super().on_upstream_stream()` for ports the override does not handle
- **Why:** Unhandled ports vanish without delegation to the base implementation

#### WV312 — on_pulse() override must delegate to super()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `on_pulse()` override never calls `super().on_pulse()`
- **Fix:** Call `super().on_pulse()` at the start of the override
- **Why:** ManualNode relies on the base implementation to auto-trigger `execute()`

#### WV321 — emit_stream() targets an undeclared port
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `emit_stream(port_name, ...)` where `port_name` is not a declared output port or registered widget
- **Fix:** Verify the port name matches an `add_output()` or OUTPUT-role widget
- **Why:** The streamed value goes into the void — usually a typo in the port name

#### WV322 — STREAM_ONLY widget never receives an emit_stream()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** Widget registered `STREAM_ONLY` but the node never calls `emit_stream()` for it
- **Fix:** Add `emit_stream()` calls for the widget's name, or use a different policy
- **Why:** A STREAM_ONLY widget only updates via emit_stream(); if the node never emits that name the widget is permanently dead

### WV4xx — Write Pathways

#### WV401 — Direct .setText() on a registered DISPLAY widget
- **Severity:** Error (strict/relaxed), Warning (loose) — **heuristic**
- **Trigger:** Node calls `self.<display_widget>.setText()` / `setPlainText()` / `setHtml()` directly
- **Fix:** Use `push_display('name', value)` instead
- **Why:** Direct calls bypass WidgetCore, so dock mirrors and persistence desync

#### WV402 — apply_port_value() targeting an action / button widget
- **Severity:** Error (all modes)
- **Trigger:** `apply_port_value()` called on a SyncButton, QPushButton, or QToolButton
- **Fix:** Use `btn.set_label(...)` / `btn.setEnabled(...)` directly
- **Why:** `apply_port_value()` on an action widget is interpreted as a value write and can cancel the running worker

#### WV403 — user_edit=True passed to apply_port_value from node code
- **Severity:** Error (strict/relaxed), Warning (loose)
- **Trigger:** `apply_port_value(..., user_edit=True)` from node code
- **Fix:** Remove `user_edit=True`; it is framework-internal
- **Why:** Tells the framework a write came from the human, polluting undo history and triggering eval

### WV5xx — Lifecycle / State

#### WV501 — on_evaluate_finished() must call super() first
- **Severity:** Error (all modes)
- **Trigger:** `on_evaluate_finished()` does not call `super().on_evaluate_finished()` as its first statement
- **Fix:** Move `super().on_evaluate_finished()` to the first statement
- **Why:** The base implementation refreshes cached values that your override then reads

#### WV502 — cleanup() must call super().cleanup() last
- **Severity:** Error (all modes)
- **Trigger:** `cleanup()` never calls `super().cleanup()`, or does not call it as its last statement
- **Fix:** Call `super().cleanup()` as the last statement in `cleanup()`
- **Why:** `super().cleanup()` detaches signals and the proxy; code after it runs against a half-destroyed node and can segfault

#### WV503 — Threaded node cleanup() should call cancel_compute()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** Threaded node's `cleanup()` does not call `cancel_compute()`
- **Fix:** Add `self.cancel_compute()` before `super().cleanup()`
- **Why:** No worker thread should still be running as the node is torn down

#### WV504 — Threaded node should define cleanup()
- **Severity:** Warning (strict), Off (relaxed/loose)
- **Trigger:** Threaded node defines no `cleanup()`
- **Fix:** Add a `cleanup()` that calls `cancel_compute()` and `super().cleanup()`
- **Why:** Threaded nodes own a worker thread and signal connections; without cleanup those leak
- **Note:** Inherited `cleanup()` counts; abstract base classes are exempt

#### WV505 — restore_state() must restore values under suppress_signals()
- **Severity:** Error (strict/relaxed), Warning (loose) — **heuristic**
- **Trigger:** `restore_state()` calls `apply_port_value()` without wrapping in `suppress_signals()`
- **Fix:** Wrap value restoration in `with self._widget_core.suppress_signals():`
- **Why:** Otherwise each restored value triggers eval and writes false undo history

#### WV506 — get_state() override without a matching restore_state()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** Node overrides `get_state()` but not `restore_state()`
- **Fix:** Add a matching `restore_state()` implementation
- **Why:** Dynamic structure is saved but never rebuilt on load

#### WV507 — Custom signal connected but never disconnected in cleanup()
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** Signal connected in a method but never disconnected in `cleanup()`
- **Fix:** Mirror every `connect()` with a `disconnect()` in `cleanup()`
- **Why:** A custom signal connected but never disconnected leaves a cross-thread callback that can fire into a half-destroyed node

#### WV508 — Node owns a widget with a cleanup() hook but never calls it
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** `self.X = SomeWidget(...)` in `__init__`, where `SomeWidget` is a project widget class that defines `cleanup()` (itself or through a project-local base), and no `cleanup()` in the node's chain calls `self.X.cleanup()`
- **Fix:** Call `self.X.cleanup()` in the node's `cleanup()`, before `super().cleanup()`
- **Why:** WidgetCore does not forward teardown to registered widgets. A node removed in the same event-loop turn it was built in leaves the widget's deferred work (single-shot bootstraps, debounce timers, StyleManager subscriptions) queued. When that work fires, the node is unreachable garbage, and a collection during the callback can delete the widget tree under the running slot. This is the RII import widget crash from 2026-09 (Veil)
- **Note:** Needs the widget class in the same lint run; widgets from other packages are invisible and never flagged. Pairs with WVW604

#### WV520 — Node version metadata is coherent
- **Severity:** Error (strict), Warning (relaxed), Info (loose)
- **Trigger:** `node_version` / `node_state_api` declared as a non-int or `< 1`;
  a class overriding `get_state()` / `restore_state()` that does not declare
  `node_state_api` on itself; `node_state_api > 1` with no `migrate_state()`;
  a `migrate_state()` that can never be called; `node_supersedes` naming a
  class that is still registered
- **Fix:** Declare `node_state_api` on the class that owns a hand-written state
  dict; add `migrate_state()` alongside a bump; drop the collision
- **Why:** The loader compares integers, so a string version matches nothing.
  Only the author of a custom `get_state()` knows its shape, so only they can
  own the number — the framework cannot derive it. And a `node_supersedes`
  entry naming a live class hands that node's saved graphs to a different one
- **Note:** Deliberately *not* "every node must declare a version":
  `BaseControlNode` defaults both to `1`, so a presence rule would fire on all
  100 node classes on day one and then never say anything useful

#### WV521 — State shape changed without a node_state_api bump
- **Severity:** Error (strict/relaxed), Warning (loose) — **heuristic**
- **Trigger:** A class's persisted-state signature differs from
  `weave_lint/node_state_manifest.json` while `node_state_api` is unchanged
- **Fix:** Bump `node_state_api` and add `migrate_state()`, or — if the change
  does not affect what is persisted — regenerate the manifest with
  `--write-state-manifest`
- **Why:** Every saved graph will restore the old shape into the new class. An
  unenforced version field is worse than none: it manufactures confidence
- **Signature:** graph ports (`name`, `datatype`), persisted widget bindings
  (`name`, `role`, `datatype`, bound widget class), and an `ast.dump` hash of
  `get_state()` / `restore_state()` when overridden. `PortRole.DISPLAY`
  bindings are excluded (computed, never persisted), and comments, docstrings
  and reformatting do not change the hash
- **Widgets:** the manifest carries a second section keyed by widget class,
  holding `default_datatype` and the structure of the `MirrorContract`'s
  `read_value` / `write_value`. A widget that changes its payload shape with
  the node file untouched fires WV521 **on every node that binds it** — the
  widget carries no version number of its own (deliberately: a second
  hand-maintained number is what §5 exists to avoid), so the bump belongs on
  the node that persists its value
- **Note:** The custom arm is conservative by design — no static analysis can
  diff what a hand-written `get_state()` puts in the dict, so any real change
  inside it counts as a shape change. Silence one with `# noqa: WV521`
- **Requires:** the committed manifest. Without one the rule stays silent,
  which is correct before anyone has written one

#### WV522 — A class in the state manifest has vanished from its file
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** The manifest records a class as living in this file, and neither
  this file nor any other analysed file defines it
- **Fix:** If it was replaced, add `node_supersedes = ('OldName',)` to the
  replacement; if it is genuinely retired, regenerate the manifest
- **Why:** Every saved graph containing it now loads it as a missing-node
  placeholder. That may be intended — but this is the only moment anyone will
  think of `node_supersedes`
- **Note:** A class that moved to another module does not trigger the rule

#### WV523 — Deprecated node class is still registered
- **Severity:** Warning (strict), Info (relaxed), Info (loose)
- **Trigger:** A node class sets `node_deprecated = True`
- **Fix:** Remove the class (and the flag) in the next release; until then it
  is kept only so saved scenes keep loading
- **Why:** `node_deprecated` hides the node from the add-node menus — the
  category tree and the drag-to-connect search — while the registry keeps
  resolving its name for saved graphs. A class left flagged release after
  release becomes a permanently hidden node nobody can add and nobody removes;
  the warning is the reminder
- **Note:** Strict only, so a release that is mid-deprecation does not fail
  relaxed CI on the node it is deliberately phasing out

#### WV511 — Never call set_state(NodeState.COMPUTING)
- **Severity:** Error (all modes)
- **Trigger:** Any method calls `set_state(NodeState.COMPUTING)`
- **Fix:** Remove manual `set_state()` calls; use the framework's evaluation machinery
- **Why:** `COMPUTING` state is driven by ThreadedNode internals; setting it by hand desyncs the evaluator's state machine

#### WV512 — Overridden on_ui_change() must call super().on_ui_change()
- **Severity:** Error (all modes)
- **Trigger:** `on_ui_change()` override never calls `super().on_ui_change()`
- **Fix:** Call `super().on_ui_change()` in the override
- **Why:** The graph is never marked dirty and the node stops re-evaluating

#### WV513 — on_ui_change() should not call setVisible() — use bind_visibility()
- **Severity:** Warning (strict), Info (relaxed/loose)
- **Trigger:** `on_ui_change()` calls `setVisible()`, `setHidden()`, `hide()`, or `show()`
- **Fix:** Declare visibility rules with `bind_visibility()` in `__init__` instead
- **Why:** Imperative `setVisible()` in `on_ui_change()` fights the framework's layout pass

#### WV514 — bind_visibility() references an unregistered port name
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `bind_visibility(trigger_port=...)` or mapping references a port name not in registered ports/widgets
- **Fix:** Verify the port name matches a registered port or widget
- **Why:** A bind_visibility referencing a port name that was never registered silently does nothing — usually a typo

### WV6xx — Widgets / Mirror

#### WV601 — __mirror__ must be a class attribute, not module-level
- **Severity:** Error (all modes)
- **Trigger:** `__mirror__` defined at module level instead of inside the class
- **Fix:** Move `__mirror__` inside the class body
- **Why:** `resolve_mirror_contract()` looks up `cls.__dict__["__mirror__"]` and walks the MRO; a module-level binding is invisible and the widget falls back to a generic clone

#### WV602 — CompositeValueWidget must connect inner signals to _notify_value_changed
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** CompositeValueWidget subclass never connects an inner signal to `self._notify_value_changed`
- **Fix:** Connect inner widget signals to `_notify_value_changed` (directly or via an intermediate slot)
- **Why:** Without it, user edits never reach the mirror — the widget looks dead
- **Note:** Read-only widgets that wire no inner signals at all are exempt
- **Known limitation:** The linter only detects **direct** connections (`self._tree.connect(self._notify_value_changed)`). It does **not** detect indirect routing through intermediate methods (`self._tree.connect(self._on_item_changed)` → `_on_item_changed()` → `self._notify_value_changed()`). This produces false positives on widgets like `ToolTreeWidget` and `HookSelectWidget` that route through intermediate handlers.

#### WV603 — Explicit read_value/write_value contract alongside a USER property
- **Severity:** Error (strict), Off (relaxed/loose) — **heuristic**
- **Trigger:** `__mirror__` declares explicit `read_value`/`write_value`/`value_signal` AND the class exposes a `Property(..., user=True)`
- **Fix:** Pick one path — either use the USER property auto-synthesis or declare explicit mirror keys, not both
- **Why:** Two competing value paths confuse the mirror resolver

#### WV604 — Decorative widget __mirror__ should declare clone only
- **Severity:** Warning (strict/relaxed), Off (loose) — **heuristic**
- **Trigger:** Decorative widget (separator, divider, header, QFrame) declares `read_value`, `write_value`, `value_signal`, or `action_signal` in `__mirror__`
- **Fix:** Declare `clone` only — remove all value/action keys
- **Why:** Value/action keys make the framework treat scenery as stateful, causing false persistence and restoration

#### WV605 / WVW801 — Labelled button with no icon never collapses
- **Severity:** Info (strict/relaxed), Off (loose)
- **Trigger:** `SyncButton` / `SyncToolButton` built with a literal label that its `SEMANTIC_CATEGORIES` do not know, no `initial_icon`, and no `set_icon_name()` on it later in the module
- **Fix:** Pass `initial_icon=`, add the label to the button's `SEMANTIC_CATEGORIES` (a generic verb belongs there), or opt out with `collapsible=False`
- **Why:** A button collapses to its icon when its row gets too narrow, so a node can be dragged narrower than its labels (§13.1). Without an icon it keeps its label's width, and so do its row and the node or pane around it
- **Note:** The label maps are read from `weave/widgets/sync_button.py` and `weave/library/sync_tool_button/widgets/sync_tool_button.py`; outside a Weave checkout the rule is silent. `show_icon=False` / `show_label=False` count as a choice

#### WV606 / WVW802 — Plain QSplitter instead of WeaveSplitter
- **Severity:** Warning (strict), Info (relaxed), Off (loose)
- **Trigger:** A `QSplitter(...)` constructed (subclassing `QSplitter` is not flagged)
- **Fix:** Use `weave.widgets.weave_splitter.WeaveSplitter`
- **Why:** A plain splitter's grip follows no theme (a stylesheet freezes it at Qt's grey) and it cannot restack when its panes get cramped (§14.1)
- **Note:** A standalone tool that imports nothing from Weave (`weave/themes/swatches.py`) carries a `noqa`

#### WV607 / WVW803 — Stacked WeaveSplitter restacks without bounded_only
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `WeaveSplitter(Qt.Orientation.Vertical, restack=<truthy constant>)` without `bounded_only=True`
- **Fix:** Pass `bounded_only=True`, unless the splitter only ever lives in a pane
- **Why:** A node is born at its content's minimum, so every restacking splitter in it starts out cramped. A stacked one turns side by side and makes the node wide and short (§14.1)

### WV7xx — Dynamic Structure

#### WV701 — remove_ports() takes a list, not a string
- **Severity:** Error (all modes)
- **Trigger:** `remove_ports('name', ...)` called with a bare string
- **Fix:** Use `remove_ports(['name'], ...)` — pass a list
- **Why:** Passing a bare string iterates it character-by-character and throws

#### WV702 — Do not manually call set_dirty('port_removed')
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `set_dirty('port_removed')` called explicitly
- **Fix:** Remove the call; cache invalidation after `remove_ports()` is automatic
- **Why:** Guaranteed no-op; auto-removable with `--fix`

### WV8xx — Style / Hygiene

#### WV801 — Leftover authoring artifact ([cite:N] / TODO / FIXME)
- **Severity:** Info (strict), Off (relaxed/loose)
- **Trigger:** `[cite: N]`, `TODO`, or `FIXME` comments in node code
- **Fix:** Remove or resolve the artifact; `[cite:]` form is auto-strippable with `--fix`
- **Why:** These are authoring artifacts that should not ship to production
- **Auto-fixable:** Yes — `[cite: N]` form is auto-strippable with `--fix`

#### WV802 — Bare print() in library code
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `print()` call in library code outside `__main__` self-tests and debug-helper function bodies
- **Fix:** Use the framework logger (`get_logger`) or a `_DEBUG`-gated `_dbg` helper
- **Why:** Bare `print()` is synchronous console I/O (slow on Windows, per-frame in hot paths) and bypasses the logging config
- **Exempt:** `__main__` self-tests and bodies of functions named `_dbg`, `_debug`, `_debug_print`, `_trace_print`

#### WV803 — Unguarded _dbg(f"…") on a possibly-hot path
- **Severity:** Info (strict), Off (relaxed/loose) — **heuristic**
- **Trigger:** `_dbg(f"…")` in a module that defines `_DEBUG`, not wrapped in `if _DEBUG:`
- **Fix:** Wrap hot-path `_dbg()` calls in `if _DEBUG:` so the f-string formatting is skipped when debugging is off
- **Why:** Builds its f-string (and runs any calls inside it) even when `_DEBUG` is off

### WV9xx — Layering

#### WV901 — Upward layer import: lower layer imports weave.canvas
- **Severity:** Error (strict), Warning (relaxed), Info (loose)
- **Trigger:** A file in `engine/`, `node/`, `themes/`, `widgetcore/`, or `registry/` imports `weave.canvas` at module level
- **Fix:** Relocate the shared piece down to a neutral module, or use a function-level / `TYPE_CHECKING` import for a genuine runtime call-up
- **Why:** Module-level imports couple the layers into an import cycle; only lazy imports are allowed

#### WV902 — Node registered outside a nodes/ package
- **Severity:** Error (strict), Warning (relaxed), Info (loose)
- **Trigger:** `@register_node` class lives under a `widgets/` or `functions/` package
- **Fix:** Move the class into the suite's `nodes/` package
- **Why:** Discovery only scans flat library/plugin modules and `nodes/` subpackages; a node in `widgets/` or `functions/` never registers and silently disappears from the palette

---

## Widget Rules (WVWxxx)

### WVW1xx — Widget Infrastructure

#### WVW101 — Custom value widget has neither a MirrorContract nor a CompositeValueWidget base
- **Severity:** Info (strict/relaxed), Off (loose) — **heuristic**
- **Trigger:** Widget looks value-bearing (has `value_changed` signal, USER property, or `_read`/`_write` methods) but declares no `__mirror__` and is not a `CompositeValueWidget`
- **Fix:** Subclass `CompositeValueWidget` or declare a `__mirror__`
- **Why:** The mirror resolver may not be able to sync it into dock panels

#### WVW102 — Widget __init__ does not accept a `parent` parameter
- **Severity:** Warning (strict), Info (relaxed/loose) — **heuristic**
- **Trigger:** Composite or mirrored widget's `__init__` has no `parent` parameter
- **Fix:** Use `def __init__(self, parent=None, ...)`
- **Why:** Qt parenting and the mirror clone factory both rely on `parent`

#### WVW103 — super().__init__() must be the first statement of __init__
- **Severity:** Error (all modes)
- **Trigger:** `__init__` does not call `super().__init__()` as its first statement (only leading `if ...: raise` validation guards may precede it)
- **Fix:** Move `super().__init__(...)` to the first statement
- **Why:** `super().__init__()` builds the QWidget half of the object — layouts, the focus proxy, and (for CompositeValueWidget) the suppression flag. Running widget code before it touches half-initialised state

#### WVW104 — Widget __init__ never forwards `parent` to super().__init__()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `__init__` accepts `parent` but never forwards it to `super().__init__(parent)`
- **Fix:** Forward `parent`: `super().__init__(parent)`
- **Why:** A widget that accepts `parent` but drops it on the floor is created unparented; it can leak or render in the wrong window
- **Note:** Only fires if `parent` is present (WVW102 covers the missing-parameter case)

### WVW2xx — CompositeValueWidget Contract

#### WVW201 — CompositeValueWidget subclass does not implement _read()
- **Severity:** Error (all modes)
- **Trigger:** Subclass of `CompositeValueWidget` has no `_read()` method
- **Fix:** Implement `_read()` returning the widget's current value
- **Why:** The base class raises `NotImplementedError`; the mirror engine crashes on first read

#### WVW202 — CompositeValueWidget subclass does not implement _write()
- **Severity:** Error (all modes)
- **Trigger:** Subclass of `CompositeValueWidget` has no `_write()` method
- **Fix:** Implement `_write(value)` updating the widget from a value
- **Why:** Without it, every programmatic value write (restore, upstream push) crashes

#### WVW203 — CompositeValueWidget subclass never reaches _notify_value_changed
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** CompositeValueWidget wires inner-widget signals but never calls or connects `self._notify_value_changed`
- **Fix:** Connect inner signals to `_notify_value_changed` (directly or via an intermediate slot)
- **Why:** User edits will not propagate and the mirror appears dead
- **Note:** Read-only widgets that wire no inner signals at all are exempt

#### WVW204 — CompositeValueWidget subclass overrides set_value() instead of _write()
- **Severity:** Warning (strict), Info (relaxed/loose) — **heuristic**
- **Trigger:** CompositeValueWidget subclass defines `set_value()`
- **Fix:** Override `_write()` instead
- **Why:** Overriding `set_value()` bypasses the base class's dedup and signal-blocking, reopening the feedback loops the base exists to prevent
- **Exception:** The one defensible exception is dodging the scalar `==` check for ndarray/DataFrame values (see NumpyTableWidget) — hence relaxed downgrades this to info

#### WVW205 — Inner widget connected to _notify_value_changed is missing from _internal_signal_sources()
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** Inner widget connected directly to `_notify_value_changed` but not returned by `_internal_signal_sources()`
- **Fix:** Add the inner widget attribute name to the list returned by `_internal_signal_sources()`
- **Why:** `set_value()` blocks the signals of every widget returned by `_internal_signal_sources()` before calling `_write()`. An inner widget wired straight to `_notify_value_changed` but absent from that list will re-fire during a programmatic write and emit `value_changed` twice

#### WVW206 — _read/_write/_internal_signal_sources calls self.set_value()
- **Severity:** Warning (strict/relaxed), Warning (loose) — **heuristic**
- **Trigger:** `_read()`, `_write()`, or `_internal_signal_sources()` calls `self.set_value()` (or `self.set_path()`, `self.set_markdown()`, `self.set_code()`)
- **Fix:** Mutate the inner widgets directly instead of calling the public write path
- **Why:** These hooks are called *by* `set_value()`; calling `set_value()` back from inside one of them risks unbounded recursion

#### WVW207 — CompositeValueWidget subclass re-declares value_changed / value
- **Severity:** Warning (strict), Info (relaxed/loose)
- **Trigger:** CompositeValueWidget subclass declares its own `value_changed` Signal or `value` Property
- **Fix:** Remove the re-declaration; inherit from the base class
- **Why:** `value_changed` and the USER `value` Property are defined once on CompositeValueWidget. Re-declaring either shadows the canonical version the mirror engine binds to

### WVW3xx — MirrorContract Declaration

#### WVW301 — __mirror__ must be a class attribute, not module-level
- **Severity:** Error (all modes)
- **Trigger:** `__mirror__` defined at module level instead of inside the class
- **Fix:** Move `__mirror__` inside the class body
- **Why:** `resolve_mirror_contract()` looks up `cls.__dict__["__mirror__"]` and walks the MRO. A module-level `__mirror__` is invisible to it, so the manager falls through to a generic clone — the widget loses its custom mirroring

#### WVW302 — __mirror__ clone lambda reads an attribute never assigned in __init__
- **Severity:** Warning (strict/relaxed), Warning (loose) — **heuristic**
- **Trigger:** Clone lambda reads `src._foo` but `_foo` is never assigned in `__init__`
- **Fix:** Store every constructor arg on self in `__init__`
- **Why:** The attribute access raises `AttributeError` and MirrorManagerMixin silently substitutes a vanilla widget
- **Note:** Only private attributes are checked (public ones are commonly inherited and would produce false positives)

#### WVW303 — CompositeValueWidget subclass declares read_value/write_value in __mirror__
- **Severity:** Error (strict), Warning (relaxed), Off (loose) — **heuristic**
- **Trigger:** CompositeValueWidget's `__mirror__` declares `read_value`, `write_value`, or `value_signal`
- **Fix:** Declare `clone` only — these are inherited from CompositeValueWidget
- **Why:** A CompositeValueWidget already exposes a USER `value` property that the resolver's auto-synthesis path picks up. Adding explicit mirror keys creates a second, competing value path

#### WVW304 — __mirror__ declares no clone factory
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `__mirror__` present but `clone` lambda missing
- **Fix:** Add `clone=lambda src, _b: type(src)(...)` that reconstructs the widget
- **Why:** Without a `clone` factory the panel system has no way to construct the docked copy of the widget and falls back to a generic placeholder

#### WVW305 — __mirror__ clone lambda has the wrong arity
- **Severity:** Error (all modes) — **heuristic**
- **Trigger:** Clone lambda does not accept exactly 2 positional parameters (and no `*args`)
- **Fix:** Use `lambda src, _b: ...` to accept exactly 2 arguments
- **Why:** The resolver invokes the clone factory as `clone(src, builder)` — two positional arguments. A one-arg lambda raises TypeError at clone time

#### WVW306 — __mirror__ references a signal that is not defined on the widget
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** `__mirror__` `value_signal`, `action_signal`, or `display_properties` names a signal not declared on the class (or inherited as a known Qt signal)
- **Fix:** Correct the signal name to match a declared `Signal(...)` class attribute
- **Why:** A name with no matching `Signal(...)` means the mirror binding silently never connects — usually a typo

#### WVW307 — __mirror__ display_properties entry is not a (property, signal) pair
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `display_properties` entry is not a 2-tuple `(property_name, signal_name)`
- **Fix:** Each entry must be a 2-tuple so the mirror knows which property to read and which signal announces its change
- **Why:** Malformed display_properties entries break the mirror's property↔signal binding

#### WVW308 — __mirror__ value_signal is never emitted by the widget
- **Severity:** Warning (strict), Info (relaxed/loose) — **heuristic**
- **Trigger:** `__mirror__` declares `value_signal` but the widget never calls `self.<signal>.emit(...)`
- **Fix:** Emit the signal from your setter
- **Why:** A `__mirror__` value_signal that the widget never emits means the mirror is bound to a signal that never fires — the docked copy never observes a value change

#### WVW309 — Public display-state setters not covered by display_properties
- **Severity:** Info (strict/relaxed/loose) — **heuristic**
- **Trigger:** CompositeValueWidget has public `set_*` methods (other than `set_value`) but its `__mirror__` declares no `display_properties`
- **Fix:** Add `display_properties` entries for each public setter that feeds display state
- **Why:** Without `display_properties` the panel mirror will not receive that state (reader/notify-signal/writer pattern). Informational only — state that is deliberately canvas-only (e.g. a picker's MRU history) can ignore this
- **Note:** A `set_foo` setter is not what the mirror calls: display properties are named the Qt way (see WVW310)

#### WVW310 — __mirror__ display property the mirror cannot read or write
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** A `display_properties` name with no reader (`name()` / `isName()`) or no writer (`setName()`, first letter capitalised and nothing else changed) on the class or its project bases, and no `Property` of that name. A snake_case name is always checked (Qt property names never contain `_`); a camelCase one only when the widget's Qt surface is plain `QWidget` (every `CompositeValueWidget`), against QWidget's own properties
- **Fix:** Name it in camelCase with a matching pair (`libraryPath` with `libraryPath()` / `setLibraryPath()`, forwarding to `set_library_path()`), or drop the entry if the value payload already carries that state
- **Why:** `wire_display_properties` skips a pair it cannot resolve with only a debug log, so the state never reaches a mirror and nothing says so. `library_path` looks for `setLibrary_path()`, never `set_library_path()`

#### WVW311 — __mirror__ syncs view state the widget has no view surface for
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** `sync_selection=True` without an item-view base or a `selectionModel()`; `view_state_sync` naming `expanded`/`collapsed` without a tree-view base or `expanded`/`collapsed` signals plus `expand()`/`collapse()`/`model()`; a scroll-bar state without a scroll-area base or the accessor; `headerDataChanged` without a table-view base or `horizontalHeader()`; or any state name the mirror does not know
- **Fix:** A composite that wraps a view forwards each of these to the inner view
- **Why:** The mirror looks each one up with `hasattr` and skips it when absent, so the sync silently does nothing. Skipped when a base outside the linted paths could supply them

#### WVW312 — sync_selection widget swaps its model after construction
- **Severity:** Info (strict/relaxed), Off (loose) — **heuristic**
- **Trigger:** A widget with `sync_selection=True` calls `setModel()` outside `__init__`
- **Fix:** Refill the model in place (`beginResetModel` / `endResetModel`) instead of swapping it
- **Why:** Selection sync connects to the selection models current when the mirror is wired. A new model brings a new selection model, and sync stays on the old one until the mirror is rebuilt

### WVW4xx — Action Widgets

#### WVW401 — Action widget __mirror__ declares value_signal but no action_signal
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** Action widget (has `action_signal` or subclasses `QPushButton`/`QToolButton`) has `value_signal` in `__mirror__` but no `action_signal`
- **Fix:** Add `action_signal="clicked"` to the `MirrorContract`
- **Why:** Without `action_signal`, dock mirror clicks are not forwarded back to the source widget

#### WVW402 — Action widget __mirror__ does not declare default_policy=ACTION
- **Severity:** Warning (strict/relaxed), Info (loose) — **heuristic**
- **Trigger:** Button-like widget's `__mirror__` lacks a `default_policy` declaration
- **Fix:** Add `default_policy=ACTION` to the `MirrorContract` (`action_signal` does not influence policy — it only wires mirror click-forwarding)
- **Why:** Without `default_policy=ACTION`, a button registered without an explicit `policy=` resolves to `DEFAULT` — its label may be treated as graph state, causing evaluation storms and worker cancellation
- **Important exception:** If the widget is registered with an explicit `role=`, the role's mapping wins and the contract's `default_policy` is ignored (data roles → `DEFAULT`, `DISPLAY` → `TRANSIENT`). This is intentional for composite widgets like `ToolTreeWidget` that carry `action_signal` for panel mirroring but need `DEFAULT` policy for persistence — they register with `PortRole.INTERNAL`. The linter cannot see the registration role — it only checks the contract.
- **Known limitation:** The linter checks the widget's `__mirror__` contract in isolation. It **cannot** see the node's `register_widget()` call, the `PortRole` passed there, or an explicit `policy=` argument.

#### WVW403 — Action widget mirrors `enabled` without changeEvent
- **Severity:** Warning (strict), Info (relaxed/loose) — **heuristic**
- **Trigger:** `__mirror__` mirrors the `enabled` property but the widget never overrides `changeEvent`
- **Fix:** Override `changeEvent()` and emit a paired signal on `QEvent.Type.EnabledChange`
- **Why:** `setEnabled()` on a `QPushButton` emits no signal; without `changeEvent` override, the mirror never observes the enable/disable state

### WVW5xx — Decorative / Structural Widgets

#### WVW501 — Decorative widget __mirror__ declares value/action keys
- **Severity:** Warning (strict/relaxed), Off (loose) — **heuristic**
- **Trigger:** Decorative widget (separator, divider, header, QFrame) declares `read_value`, `write_value`, `value_signal`, `action_signal`, or `display_properties` in `__mirror__`
- **Fix:** Declare `clone` only — remove all value/action/display keys
- **Why:** These keys make the framework treat scenery as stateful, causing false persistence and restoration

#### WVW502 — Decorative QFrame widget does not set the opaque_bg property
- **Severity:** Info (strict/relaxed/loose) — **heuristic**
- **Trigger:** Decorative `QFrame` never calls `setProperty('opaque_bg', True)`
- **Fix:** Add `self.setProperty('opaque_bg', True)` in `__init__`
- **Why:** WidgetCore's `ContainerTransparencyFilter` forces `border: none` on QFrames in the node body so the body shows through. A decorative QFrame must opt out with `opaque_bg` or it renders borderless and invisible

### WVW6xx — Miscellaneous

#### WVW601 — Widget registers with StyleManager but defines no cleanup() that unregisters
- **Severity:** Warning (strict), Info (relaxed/loose) — **heuristic**
- **Trigger:** Widget registers itself with a StyleManager-style registry but has no `cleanup()` that calls `unregister(self)`
- **Fix:** Add `self.unregister()` call in the widget's `cleanup()` method
- **Why:** Leaves the widget pinned for theme callbacks for the rest of the process

#### WVW602 — Leftover authoring artifact ([cite:N] / TODO / FIXME)
- **Severity:** Info (strict), Off (relaxed/loose)
- **Trigger:** `[cite: N]`, `TODO`, or `FIXME` comments in widget code
- **Fix:** Remove or resolve the artifact; `[cite:]` form is auto-strippable with `--fix`
- **Why:** These are authoring artifacts that should not ship to production
- **Auto-fixable:** Yes — `[cite: N]` form is auto-strippable with `--fix`

#### WVW603 — Stray print() call in widget code
- **Severity:** Warning (strict), Info (relaxed/loose)
- **Trigger:** `print()` call in widget code
- **Fix:** Use the framework logger (`get_logger`) instead
- **Why:** `print()` writes to stdout in production and is not level-controlled

#### WVW604 — Widget arms deferred self-work but has no cleanup() that cancels it
- **Severity:** Warning (strict), Info (relaxed), Off (loose) — **heuristic**
- **Trigger:** The widget calls `QTimer.singleShot(ms, self, callback)` (the context-object form) with no `cleanup()`, or owns `self.X = QTimer(self)` without `cleanup()` calling `self.X.stop()`
- **Fix:** Add `cleanup()` that stops the owned timers and sets a closed flag the single-shot callback checks. The owning node must call it (WV508)
- **Why:** The context object only cancels the callback once the widget is *deleted*; a node torn down before the callback fires leaves it to run on an orphaned widget tree (see WV508)
- **Note:** The plain `QTimer.singleShot(ms, callback)` form is not flagged. It is the small, self-guarding label-sizing idiom

### WVW7xx — Context Menus & Proxy Embedding

#### WVW701 — QMenu parented to a proxy-embedded widget
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** `QMenu` constructed with a widget parent inside a proxy-embedded widget
- **Fix:** Create context menus parentless (`QMenu()`), like the stock canvas builders
- **Why:** A QMenu constructed with a widget parent is repositioned by the QGraphicsProxyWidget through the scene transform — the popup drifts away from the cursor proportionally to canvas zoom

#### WVW702 — Context menu positioned via mapToGlobal()
- **Severity:** Warning (strict/relaxed), Info (loose)
- **Trigger:** Popup positioned via `mapToGlobal()` inside a proxy-embedded widget
- **Fix:** Open popups at `QCursor.pos()` instead
- **Why:** `QWidget.mapToGlobal()` does not traverse the graphics-view transform for proxy-embedded widgets, so menu positions computed with it drift with canvas zoom

#### WVW703 — Custom context menu without a canvas widget-menu builder
- **Severity:** Warning (strict), Info (relaxed/loose) — **heuristic**
- **Trigger:** Widget handles `customContextMenuRequested` but is never passed to `widget_menus.register()` in this module
- **Fix:** Register the widget with `widget_menus.register(<Class>, builder)`
- **Why:** On the canvas, right-click over this widget will show no menu at all (`build_for` returns None)
- **Note:** Heuristic — the registration may legitimately live in another module

### WVW8xx — Sizing & Layout

WVW801–WVW803 are the widget-domain codes of WV605–WV607 above: one
implementation (`weave_lint/layout.py`), so a finding follows whichever
linter a file is run through.

---

## Declaration and Rust Kernel Rules (WLxxx)

These rules are implemented in Rust by `crates/weave-lint` (tier 1 declarations
and tier 2 examples) and `crates/weave-lint-rust` (tier 3 source checks over
plugin SDK `Compute` / `DynamicNode` / `Node` impls and built-in
`weave_core::node::Kernel` / `Hooks` impls, including inside inline modules,
skipping `#[cfg(test)]`).

### WL15x — Bundled Naming and Metadata (tier 1)

#### WL151 — Bundled class or group is not in the agreed list
- **Severity:** Warning
- **Trigger:** `meta.class` or `meta.subclass` (or a missing group for a class that lists groups) is not in the file passed to `--classes` (e.g. `weave_lint/node_classes.json`)
- **Fix:** Use one of the listed classes and groups
- **Why:** Keeps Browse Nodes tidy and stops synonyms like `IO` / `File I/O` or `File` / `Files` from living side by side
- **Requires:** `--classes <file>`. Off for plugins, which choose their own classes

#### WL152 — Duplicate display name in a set
- **Severity:** Warning
- **Trigger:** Two declarations in the same `lint_all` set share the same trimmed, case-insensitive `meta.name`
- **Fix:** Give each node a distinct display name
- **Why:** Two nodes that show the same name cannot be told apart in search or menus

#### WL153 — Bundled kind ends in `Node`, or texts name NumPy, Polars or Python
- **Severity:** Warning
- **Trigger:** `kind` ends in `Node`, or `kind`, `meta.name`, `meta.class`, example titles (`examples[].title`), control texts (`label`, `text`, `description`, `placeholder`, `suffix`), choice texts (`options[].label`, `options[].doc`), or port descriptions (`inputs[].description`, `outputs[].description`) contain `numpy`, `polars` or `python` (case-insensitive). Nodes with `meta.subclass == "Code"` may mention `python` as a syntax-highlighted language in titles, controls, choices, and port descriptions, though not in `kind`, `meta.name` or `meta.class`.
- **Fix:** Drop the `Node` suffix and name what the node does, not a library it does not use
- **Why:** Built-in nodes describe their job, not an implementation library they do not link
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `"kind": "NumpyAdderNode"`, `"controls": [{"label": "Polars value"}]`, `"examples": [{"title": "NumPy sum"}]`
  - Good: `"kind": "ArrayMath"`, `"controls": [{"label": "Value"}]`, `"examples": [{"title": "Sum of an array"}]`

#### WL154 — Unknown field in declaration `meta`
- **Severity:** Warning
- **Trigger:** A declaration JSON's `meta` object contains a key outside the 13 fields `weave_core::declaration::Meta` knows (`name`, `class`, `subclass`, `summary`, `description`, `tags`, `aliases`, `icon`, `class_icon`, `subclass_icon`, `title`, `version`, `supersedes`)
- **Fix:** Rename the field to the suggested nearest known name (suffix and prefix matches are preferred before edit distance), or remove it
- **Why:** Unknown keys in `meta` are dropped silently when the declaration is deserialized
- **Example:**
  - Bad: `{"meta": {"name": "Gain", "class_icno": "star", "descr": "Scales input"}}`
  - Good: `{"meta": {"name": "Gain", "class_icon": "star", "description": "Scales input"}}`

#### WL139 — Duplicate port type name across owners or crates
- **Severity:** Warning
- **Trigger:** Two different owners or crates register the same port type name (case-insensitive) via `weave_lint::check_duplicate_type_names`
- **Fix:** Use a distinct type name or reuse the existing shared type
- **Why:** Two types sharing one name connect on the canvas and then refuse each other's values at runtime
- **Example:**
  - Bad: `[("weave-core", "DataFrame"), ("my-plugin", "dataframe")]`
  - Good: `[("weave-core", "DataFrame"), ("my-plugin", "custom_table")]`

#### WL155 — `meta.icon` not found in `weave/resources/node_icons`
- **Severity:** Warning
- **Trigger:** `meta.icon` (not starting with `:/`) has no matching `<icon>.svg` in `weave/resources/node_icons`
- **Fix:** Use an existing icon stem from `weave/resources/node_icons` or add the SVG file
- **Why:** Missing icons leave the node without its intended icon in the palette and title bar
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `{"meta": {"icon": "missing-icon"}}`
  - Good: `{"meta": {"icon": "chart-line"}}`

#### WL156 — User-facing text uses a type identifier instead of its display name
- **Severity:** Warning
- **Trigger:** User-facing declaration texts (`meta.name`, `meta.summary`, `meta.description`, port descriptions, control texts, option labels/docs, example titles) mention `DataFrame`, `Generic` (except `"Generic Display"`), `ndarray`, or `int` outside backtick code spans
- **Fix:** Use `Table`, `Any`, `Array`, or `Integer` in prose, or wrap the identifier in backticks
- **Why:** Keeps user-facing wording aligned with the type names people see in the window
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `{"meta": {"description": "Reads a DataFrame and returns an int."}}`
  - Good: `{"meta": {"description": "Reads a Table and returns an Integer (port type `int`)."}}`

#### WL157 — Input for `y` appears before input for `x`
- **Severity:** Warning
- **Trigger:** A node declares an input named `y`, `y_*`, or `*_y` before the matching `x`, `x_*`, or `*_x`
- **Fix:** Reorder the inputs so `x` comes before `y`
- **Why:** Every chart and math node follows the agreed `x` before `y` input order
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `"inputs": [{"name": "y", "type": "ndarray"}, {"name": "x", "type": "ndarray"}]`
  - Good: `"inputs": [{"name": "x", "type": "ndarray"}, {"name": "y", "type": "ndarray"}]`

#### WL158 — Zero-based input name beside one-based text
- **Severity:** Warning
- **Trigger:** A static or default-fact dynamic input named `<stem>_0` has a description or matching control label naming `<stem> 1`
- **Fix:** Number the port from 1 (`<stem>_1`) or update its text to start at 0
- **Why:** Mismatched numbering confuses users and error messages
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `{"name": "table_0", "description": "Table 1 to append."}`
  - Good: `{"name": "table_1", "description": "Table 1 to append."}`

#### WL159 — Checkbox repeats the same words in `label` and `text`
- **Severity:** Warning
- **Trigger:** A `bool` control has non-empty `label` and `text` that match (case-insensitive)
- **Fix:** Omit `label` (keeping `text` beside the checkbox) or make them say different things
- **Why:** Repeating the same words renders them twice on the same row
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `{"kind": "bool", "name": "trim", "label": "Trim parts", "text": "Trim parts"}`
  - Good: `{"kind": "bool", "name": "trim", "label": null, "text": "Trim parts"}`

#### WL161 — Status display without the label `"Status"`
- **Severity:** Warning
- **Trigger:** A `display` control named `status` or `status_text` has no label or a label other than `"Status"`
- **Fix:** Set `label` to `"Status"`
- **Why:** Matches the majority of bundled nodes so status rows read the same everywhere
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `{"kind": "display", "name": "status", "label": "Info"}`
  - Good: `{"kind": "display", "name": "status", "label": "Status"}`

#### WL162 — Control label or checkbox text in Title Case instead of sentence case
- **Severity:** Warning
- **Trigger:** A control's `label` or `text` capitalizes a word after the first that is not an acronym, a unit (`Hz`) or `NaN`
- **Fix:** Use sentence case, and write error texts and descriptions the same way (`WL557`)
- **Why:** Keeps control labels visually consistent across nodes
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `{"kind": "int", "name": "window", "label": "Window Size"}`
  - Good: `{"kind": "int", "name": "window", "label": "Window size"}`

#### WL171 — Bundled declaration has no `state.signature`
- **Severity:** Warning
- **Trigger:** A bundled declaration has an empty `state.signature`
- **Fix:** Set `state.signature` to the hash reported in the fix hint (or emit the declaration again)
- **Why:** State signatures let the manifest detect saved-state shape changes
- **Requires:** `--classes <file>`. Off for plugins
- **Example:**
  - Bad: `{"state": {"api": 1, "signature": ""}}`
  - Good: `{"state": {"api": 1, "signature": "sha256:..."}}`

#### WL192 — Example expected error uses words from another language
- **Severity:** Warning
- **Trigger:** An example's `error` string contains phrasing from another language or runtime (`has no attribute`, `argument must be a string or a real number`, `NoneType`, `Traceback`, `object is not callable`, `object is not iterable`, `object is not subscriptable`, `panicked at`, or `module 'numpy'`/`'polars'`/`'python'`)
- **Fix:** Rewrite the error message in plain words for Weave users
- **Why:** Built-in nodes should not leak Python, NumPy, Polars, or Rust panic wording into user-facing errors
- **Example:**
  - Bad: `{"error": "module 'numpy' has no attribute 'variance'"}`
  - Good: `{"error": "Variance is not available for this input."}`

#### WL204 — Chart display example output fails strict chart reader
- **Severity:** Warning
- **Trigger:** In tier 2 (`--run-examples`), the expected or actual `chart` output of a node with a `format: "chart"` display fails `weave_core::chart::ChartData::parse`
- **Fix:** Fix the example's chart object or the node's output so `ChartData::parse` accepts it
- **Why:** Catches malformed chart dictionaries that the node's own renderer would refuse
- **Example:**
  - Bad: `{"type": "line", "series": [{"name": "a", "x": [1], "y": [1, 2]}]}`
  - Good: `{"type": "line", "series": [{"name": "a", "x": [1, 2], "y": [1, 2]}]}`

#### WL205 — Example error text is too long or repeats a long input
- **Severity:** Warning
- **Trigger:** In tier 2 (`--run-examples`), an error returned by an example exceeds 300 characters or repeats a string input/param of 50+ characters verbatim
- **Fix:** Shorten the error message and truncate or summarize long inputs
- **Why:** Long or echoed errors crowd node status lines and logs
- **Example:**
  - Bad: `Err("Bad value: <1000-character input>")`
  - Good: `Err("Bad value (1000 characters): expected a number.")`

### WL509–WL519, WL550–WL559 — Rust Kernel Source (tier 3)

#### WL509 — No node implementation found in crate
- **Severity:** Warning
- **Trigger:** `weave-lint-rust` scanned a crate and found no `impl Compute`, `impl Kernel`, `impl Hooks`, `impl DynamicNode`, `impl Node`, or custom trait passed via `--node-trait NAME` outside `#[cfg(test)]` (including node impls written inside `macro_rules!` bodies)
- **Fix:** Implement `weave_core::node::Kernel` or `weave_node::Compute`, pass `--node-trait NAME`, or check the crate path passed to `weave-lint-rust`
- **Why:** Emitted once per crate so a run that checked nothing does not look clean
- **Note:** `weave-lint-rust` counts registered nodes (not `impl Kernel` blocks), reads node impls from `macro_rules!` bodies (following function paths passed as arguments), takes each node's context parameter from its signature (not only the name `ctx`), reports every kind when a single type is registered under multiple kinds (e.g. `TextInput, TextBox`), and deduplicates Clippy findings emitted for multiple cargo targets

#### WL516 — `unwrap` / `expect` in compute
- **Severity:** Info
- **Trigger:** `.unwrap()` or `.expect(...)` inside `compute` or a lifecycle hook
- **Fix:** Return `Err(...)` with `?` so the node says why it failed
- **Why:** A panic is caught at the boundary, but `?` gives the person a clear message
- **Note:** Zero-argument `.lock().unwrap()`, `.lock().expect(...)`, `.read().unwrap()`, `.write().unwrap()`, `.into_inner().unwrap()` (and their `.expect(...)` forms) on locks are allowed because a lock only fails after an earlier panic
- **Example:**
  - Bad: `let n = text.parse::<i64>().unwrap();`
  - Good: `let state = self.state.lock().unwrap();` or `let n = text.parse::<i64>().map_err(KernelError::new)?;`

#### WL518 — Error text displayed or returned as a normal value
- **Severity:** Warning (error in CI for built-in crates via `--deny WL518`)
- **Trigger:**
  1. Inside `compute`, a `ctx.display(..., msg)` (or SDK `ctx.status(msg)`) call writes an error text and the same block returns a normal value (not `Err(...)`). The word `error:` / `failed:` counts only at the start of the text, after a full stop (`. `), or when the value comes from an `Err` arm or branch, so statistics text such as `"Standard error: 0.250"` is ignored. The message shows the text as a person sees it (`Write Error: ...` instead of `"Write Error: {}"`) and names the line of the normal return.
  2. Error texts are followed through `format!` templates, local variables, tuple elements, struct fields (including `if`/`match`), local closures called in `compute`, and helper functions across multiple hops in the same crate (including inside `#[cfg(...)]` helper modules), with a depth limit and cycle protection.
  3. Inside `compute`, `.unwrap_or(...)` or `.unwrap_or_else(|_| ...)` supplies an error text literal (such as `"Conversion Error"`, `"Read Error"`, `"Write Error"`, or `"Error: ..."`) as a normal output fallback.
- **Fix:** Return `Err(KernelError::new(...))` (or `Err(...)` for SDK nodes) instead of showing or returning an error text with a normal value
- **Why:** Returning a made-up value hides failures from downstream nodes and from the engine
- **Note:** Ordinary status texts (`"Waiting for input"`, `"0 errors found"`, `"Standard error: 0.250"`, `"Checking error: none so far"`, `"Error: 0"`, `"Error: no errors"`) and error displays followed by `return Err(...)` (including via a void status helper) or inside a `.map_err(...)` closure are left alone; real errors like `"Error: no file found"` are still flagged
- **Example:**
  - Bad: `ctx.display("status", format!("Write Error: {e}")); return unchanged();`
  - Good: `write_text(&path, &text).map_err(|e| KernelError::new(format!("Write Error: {e}")))?;`

#### WL519 — Error dropped without handling or reporting it
- **Severity:** Warning (error in CI for built-in crates via `--deny WL519`)
- **Trigger:** In `compute` and the helpers it calls (same crate, depth limit and cycle protection, including behind `#[cfg(...)]`):
  1. `if let Ok(..) = expr { ... }` without an `else` branch (including inside let chains like `if cond && let Ok(t) = expr`), unless the `then` block always exits via `return`/`break`/`continue` or the `Err` branch of the same result was already checked;
  2. `match` on a `Result` (with an `Ok` arm) that has an empty `Err(_)`, `Err(..)`, or `_` arm (`{}` or `()`);
  3. `expr.ok();` or `let _ = expr.ok();` where the `None` result is ignored;
  4. `let _ = expr;` on a `Result` (excluding channel sends, `String` writes, locks, `find_iter`, and temp-file cleanup `remove_file`/`remove_dir`/`remove_dir_all`);
  5. `expr.unwrap_or_default()` on a `Result` from reading a file or parsing input.
- **Fix:** Propagate the error with `?`, handle the `Err` branch, or document why ignoring it is safe with `// weave-lint: allow(WL519) reason`
- **Why:** Dropping an error silently leaves the node looking healthy while missing or corrupt data goes unnoticed
- **Example:**
  - Bad: `if let Ok(j) = serde_json::from_str::<Value>(s) { state = j; }`
  - Good: `let j = serde_json::from_str::<Value>(s).map_err(KernelError::new)?;`

#### WL550 — Empty value returned while waiting for input
- **Severity:** Warning (error in CI for built-in crates via `--deny WL550`)
- **Trigger:** Inside `compute` (and helpers it calls), a `ctx.display(..., msg)` or `ctx.status(msg)` shows text starting with `Waiting` or `Connect` and returns an empty array, empty list, empty dictionary/map, empty text, `0`, or `0.0` instead of `Value::None` (including when the waiting text is shown in a branch and the empty value was initialized before it and returned at the end)
- **Fix:** Return `Value::None` (or `KernelOutput::Nothing`) while waiting so downstream nodes know nothing is connected yet
- **Why:** Returning an empty value or `0` while waiting makes downstream nodes compute on fake data or fail confusingly
- **Example:**
  - Bad: `ctx.display("status", "Waiting for input"); return out([("result", Value::Int(0))]);`
  - Good: `ctx.display("status", "Waiting for input"); return out([("result", Value::None)]);`

#### WL551 — Error or status text uses words from another language
- **Severity:** Warning (error in CI for built-in crates via `--deny WL551`)
- **Trigger:** An error (`Err(...)`, `KernelError::new(...)`, `KernelError::cancelled(...)`, `.map_err(...)`, `.ok_or(...)`, `.ok_or_else(...)`) or status (`ctx.display(...)`, `ctx.status(...)`) string in `compute`, helpers it calls, or shared crate functions contains phrasing from another language or runtime (`has no attribute`, `argument must be a string or a real number`, `NoneType`, `Traceback`, `object is not callable`, `object is not iterable`, `object is not subscriptable`, `panicked at`, or `module 'numpy'`/`'polars'`/`'python'`)
- **Fix:** Rewrite the message in plain words for Weave users without naming another language's runtime
- **Why:** Users see Weave's own wording, not leftover Python, NumPy, Polars, or Rust panic text
- **Example:**
  - Bad: `Err(format!("float() argument must be a string or a real number, not '{}'", kind))`
  - Good: `Err(format!("Expected a number or numeric text, got {kind}."))`

#### WL552 — Invalid or unused `weave-lint: allow` comment
- **Severity:** Warning
- **Trigger:** A `// weave-lint: allow(RULE) reason` comment on the same line or the line above a finding:
  1. tries to allow an error rule (`WL510` or `WL511`),
  2. names an unknown rule id,
  3. omits the reason explaining why the finding is safe to ignore, or
  4. matches no finding.
- **Fix:** Fix the rule id, add a short plain-English reason, remove the allow comment for error rules, or remove stale allow comments
- **Why:** Allow comments must stay specific, justified, and up to date; the count of allowed findings is shown in the summary and JSON report
- **Example:**
  - Bad: `// weave-lint: allow(WL519)`
  - Good: `// weave-lint: allow(WL519) optional cache file; missing file is expected`

#### WL553 — `byte as char` in a message
- **Severity:** Warning
- **Trigger:** An error, status, or `format!` message inside `compute` casts a byte expression to `char`
- **Fix:** Decode the full UTF-8 character (`str::chars().next()`) or escape invalid bytes
- **Why:** Casting a raw UTF-8 byte with `as char` splits non-ASCII characters apart
- **Example:**
  - Bad: `Err(KernelError::new(format!("Unexpected byte '{}'", b as char)))`
  - Good: `Err(KernelError::new(format!("Unexpected character '{ch}'")))`

#### WL554 — `let _ = name;` hides a leftover variable
- **Severity:** Warning
- **Trigger:** A `let _ = name;` statement on a plain identifier inside `compute`
- **Fix:** Remove the unused variable, prefix its declaration with `_`, or call `drop(name)` if intentional
- **Why:** Hides leftover dead variables instead of cleaning them up
- **Example:**
  - Bad: `let leftover = 42; let _ = leftover;`
  - Good: `// remove the unused variable, or use drop(guard)`

#### WL555 — Number placeholder before a fixed plural in a message
- **Severity:** Warning
- **Trigger:** A `format!` template in `compute` places a count placeholder directly before a fixed plural noun (such as `"{} points"`, `"{n} items"`, `"{} chars"`), skipping invariant nouns like `series`, ratios like `"{done}/{total} files"`, and limit phrases like `"at most {} bars"`
- **Fix:** Choose the singular noun when the count is 1
- **Why:** Avoids messages such as `"1 points"` or `"1 items"`
- **Example:**
  - Bad: `format!("Found {} points", n)`
  - Good: `format!("Found {n} {}", if n == 1 { "point" } else { "points" })`

#### WL556 — `allow(dead_code)` hides unused code outside tests
- **Severity:** Warning
- **Trigger:** `#[allow(dead_code)]`, `#![allow(dead_code)]`, or `#[cfg_attr(not(test), allow(dead_code))]` outside `#[cfg(test)]`
- **Fix:** Wire the code into the real path, move test-only helpers into `#[cfg(test)]`, or add `// weave-lint: allow(WL556) reason`
- **Why:** Code kept alive only for tests can hide a broken real code path
- **Example:**
  - Bad: `#[cfg_attr(not(test), allow(dead_code))] fn parse_v2() {}`
  - Good: `#[cfg(test)] fn test_fixture() {}`

#### WL557 — Error text names a control differently from its label
- **Severity:** Warning
- **Trigger:** An error string uses a flipped/shortened form (such as `"Stop 0"` or `"Stop {d}"`) of a 3-word indexed control label (`"Dim 0 Stop"` or `"Dim {d} Stop"`) found in the crate's declarations or `format!` labels, or any text in the source writes a declared label with other capitals (`"Sample Rate"` for `"Sample rate"`)
- **Fix:** Use the exact control label text in the error message
- **Why:** Users look for the control name reported by the error
- **Example:**
  - Bad: `Err(KernelError::new(format!("Stop {d} must be >= 0"))) // label is "Dim {d} Stop"`
  - Good: `Err(KernelError::new(format!("Dim {d} Stop must be >= 0")))`

#### WL558 — Second table type or `TableSource` outside `weave-core`
- **Severity:** Warning
- **Trigger:** A crate other than `weave-core` implements `TableSource` or implements `Opaque` returning `"DataFrame"` (case-insensitive)
- **Fix:** Reuse `weave_core::table::Table`
- **Why:** Keeps one shared table type across all bundled and plugin nodes
- **Example:**
  - Bad: `impl TableSource for MyTable { ... }`
  - Good: `// use weave_core::table::Table`

#### WL559 — Duplicate type registration across types or crates
- **Severity:** Warning
- **Trigger:** Two different types, or two crates checked in one run of `weave-lint-rust`, register the same case-insensitive name via `Opaque::type_name`, `TypeRegistry::register`, or `TypeRegistry::register_declared`
- **Fix:** Use a distinct type name or reuse the existing shared type
- **Why:** Two types sharing one name connect on the canvas and then refuse each other's values at runtime
- **Example:**
  - Bad: `crate_a::TableA` and `crate_b::TableB` both return `"DataFrame"`
  - Good: `crate_b::CustomTable` returns `"CustomTable"`

---

## Policy Resolution Order (for Linter Authors)

The linter rule **WVW402** checks the widget's `__mirror__` contract statically. It **cannot** see the node's registration role (which is only known at `register_widget()` call time). The resolution order (implemented by `_resolve_default_policy` in `weave/widgetcore/core.py`) is:

1. **Explicit** `policy=` argument (highest precedence) — linter cannot check this
2. **Caller-supplied `role=`:** `DISPLAY` → `TRANSIENT`, everything else (INTERNAL, BIDIRECTIONAL, INPUT, OUTPUT) → `DEFAULT` — linter cannot check this
3. **Contract-driven:** `default_policy` declared in `__mirror__` → that policy (e.g. `ACTION` on button contracts). `action_signal` plays **no part** in policy resolution.
4. **Fallback:** the contract-defaulted role is mapped as in step 2.

The linter emits WVW402 when a button-like widget lacks `default_policy` in its contract, because from the contract alone it cannot determine the widget is intended as an action surface rather than graph state.

**Key distinction:** The linter warns about the **contract**, not the **registration**. A widget with `default_policy=ACTION` in its contract but registered with an explicit data role will correctly resolve to `DEFAULT` at runtime; a widget registered with an explicit `policy=` overrides everything. The linter cannot see across the registration boundary.

---

## Severity Levels

| Level | Name | Meaning |
|---|---|---|
| **E** | Error | Must fix — will cause runtime failure or data loss |
| **W** | Warning | Should fix — likely to cause problems |
| **I** | Info | Informational — consider fixing for code quality |
| **X** | Off | Disabled in this mode |

---

## Mode

| Mode | Description |
|---|---|
| `relaxed` | Default — shows W and I, skips heuristic rules |
| `strict` | Shows all rules including heuristics |
| `loose` | Shows only E |

---

## Fixers

The linter supports `--fix` for auto-fixable rules:

| Rule | Domain | Fixer | Description |
|---|---|---|---|
| WV104 | Node | Auto | Rewrites ClassVar annotations to documented form |
| WV702 | Node | Auto | Removes redundant `set_dirty('port_removed')` statements |
| WV801 | Node | Auto | Strips `[cite: N]` authoring artifacts |
| WVW602 | Widget | Auto | Strips `[cite: N]` authoring artifacts |

No other rules have auto-fixers. Manual fixes require editing the source code directly.

---

## Baselines

A baseline records findings a team has agreed to carry, so a stricter mode can
be adopted without drowning in legacy diagnostics. Entries match on
`(path, code, message)` — never the line number, so unrelated edits that shift
lines do not break them.

```bash
python -m weave_lint node weave/ --write-baseline weave_lint/baseline.json
python -m weave_lint node weave/ --baseline weave_lint/baseline.json
```

### Entries go stale silently

Matching on the exact message is what makes a baseline survive line shifts, and
also what makes it rot. Anything that changes a message — a rename, a reworded
diagnostic, a rule that stops firing — leaves an entry that matches nothing.
Nothing complains, because a baseline's whole job is to be quiet. Two rounds of
this happened in September 2026: the D86 `gguf_model` → `model_handle` rename
orphaned four entries, and the WV204 fix (below) orphaned twenty-seven.

`--check-baseline` reports them and exits non-zero:

```bash
python -m weave_lint node weave/ --baseline weave_lint/baseline.json --check-baseline
python -m weave_lint node weave/ --baseline weave_lint/baseline.json --check-baseline --prune-baseline
```

An entry is only judged when the run could have reproduced it:

| Entry | Verdict | Why |
|---|---|---|
| File linted, rule live, finding gone | **obsolete** | Nothing suppresses anything |
| File not in this run (or excluded, or unparseable) | kept | The run says nothing about it |
| Rule OFF in this mode, `--ignore`d, or outside `--select` | kept | It would miss every time; dropping it would flood the next strict run |

`--prune-baseline` rewrites the file without the obsolete entries and exits 0.
CI runs `--check-baseline`, so a baseline can no longer quietly hollow out.

---

## Known Limitations

### WV602 — Indirect Signal Routing False Positives
The linter rule WV602 (`weave_lint/node/rules.py`) only detects **direct** connections to `_notify_value_changed` (`self._tree.connect(self._notify_value_changed)`). It does **not** detect indirect routing through intermediate methods (`self._tree.connect(self._on_item_changed)` → `_on_item_changed()` → `self._notify_value_changed()`). This produces false positives on widgets like `ToolTreeWidget` and `HookSelectWidget` that route through intermediate handlers.

### WVW402 — Cannot See Registration Role
The linter rule WVW402 checks the widget's `__mirror__` contract in isolation. It **cannot** see:
1. Which node registers the widget
2. What `PortRole` is passed to `register_widget()`
3. What explicit `policy=` argument is used

A button-like widget that receives `policy=ACTION` explicitly at `register_widget()` time is safe at runtime, but the linter will still suggest declaring `default_policy=ACTION` on the contract because it cannot see the registration.

---

## Changelog

### 2026-09-27 — Mirror wiring rules

**Added:**
- WVW310 — a `display_properties` name the mirror cannot resolve to a
  reader and a writer (§13.3 / §20).
- WVW311 — `sync_selection` / `view_state_sync` on a widget that lacks, or
  does not forward, the view surface they wire (§13).
- WVW312 — a `sync_selection` widget that swaps its model after
  construction (§13).

WVW309's message now names the Qt naming convention. The shipped Weave and
Silk trees are clean; Veil's material widgets named `library_path` (and
`search_text`) — pairs that never wired — and its refractiveindex.info
browser synced a tree it did not forward.

---

### 2026-09-25 — Sizing & layout rules

**Added:**
- WV207 — ports on one side that a squeezed node elides alike (§4.3).
- WV605 / WVW801 — a labelled button with no icon never collapses (§13.1).
- WV606 / WVW802 — a plain `QSplitter` where `WeaveSplitter` belongs (§14.1).
- WV607 / WVW803 — a stacked `WeaveSplitter` that restacks without
  `bounded_only` (§14.1).

The shipped tree is clean of all four: six library and silk buttons got
icons (`Rescan` joined both label maps), `OneWayAnova`'s inputs are
`A`–`D` like its siblings', and the swatch tool's splitter carries a `noqa`.

---

### 2026-09-19 — WV204 knows project-registered types; baselines are audited

**Fixed:**
- WV204 folds `ProjectIndex.custom_types` into its known set, the way WV206
  already did. A plugin's port types are registered at import via
  `PortRegistry.register()`; without this they were permanently "not a known
  registry identifier", a finding no edit could satisfy. 48 findings over
  `weave/` → 0, all of them silk port types. Not severity-gated, unlike
  `EXAMPLE_EXTRA_DATATYPES`: a registration is a fact, not a tolerance.

**Added:**
- `--check-baseline` / `--prune-baseline` (see **Baselines**). 27 of the 48
  WV204 findings sat in `baseline.json` and became dead entries the moment the
  rule was fixed — the second such round in two days. CI now fails on them.

---

### 2026-07-18 — Full Rule Coverage Update

**Complete rewrite** of the rulebook to cover both node (WVxxx) and widget (WVWxxx) domains. Previous version only documented widget rules.

**Added:**
- All 43 node rules (WV101–WV902) with descriptions, severities, and fix patterns
- All 36 widget rules (WVW101–WVW703), including 17 previously undocumented rules
- Node auto-fixers section (WV104, WV702, WV801)
- Known limitations section (WV602 false positives, WVW402 registration blind spot, binding_policy.py doc bug)
- Mode name corrected: "permissive" → "loose" (matches `common.py`)

**Rationale:** The previous rulebook was incomplete — 17 widget rules and all node rules were missing. Developers reading it had a false sense of completeness. This rewrite brings the rulebook into parity with the actual linter implementation.

---

*End of Rulebook. For the full implementation guidelines, see `Weave_Custom_Node_Implementation_Guidelines - v6.md`.*

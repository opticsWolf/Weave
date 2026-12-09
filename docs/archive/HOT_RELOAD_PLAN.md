> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

# Weave Hot Load / Hot Reload & Node Versioning Plan

**Written:** 2026-08-31 (audit of `dev` @ `7f96289`)
**Status:** PLANNED — no implementation has started; this document is the basis.
**Prerequisite reading:** `PLUGIN_STRUCTURE_PLAN.md` (load-policy axis, suite
layout), `WRITING_A_PLUGIN.md`, `REFACTOR_HANDOVER.md`.

Every claim below cites the file it was verified at. Re-verify citations before
working an item — the code moves.

---

## 0. Goal & non-goals

Six user stories. The first three are **one mechanism** (§2); stories 4 and 5
are what it takes for something other than a human hand to drive it
(§3.10–§3.11); story 6 is the substrate story 5 turned out to need
(§3.12).

1. *"I just wrote a new node / widget / plugin. Show it in this running session
   without restarting."* — **hot load**.
2. *"I just changed a node I'm using. Pick up the change without losing my
   graph."* — **hot reload**.
3. *"I'm opening a workflow from three months ago. Some nodes have changed or
   disappeared. Tell me exactly what happened, don't silently mangle it."* —
   **versioning / compatibility**.
4. *"Code just wrote a node — a script, a generator, an agent (`plugins/silk`)
   — and it needs to load it, be told precisely why if it can't, and try
   again."* — **the programmatic surface** (§3.10).
5. *"The change is one no reload can absorb. Restart the app and give me my
   session back."* — **relaunch** (§3.11).
6. *"Weave died — crash, power cut, a plugin taking the process down. Give me
   back what I had, and don't make me remember to save in the first place."*
   — **autosave & crash recovery** (§3.12).

Story 6 arrived as relaunch's substrate: relaunch has to snapshot a live
session to a file and restore it in a new process, which is precisely what
autosave writes and crash recovery reads. Having built the artefact, shipping
only the restart button would be a choice to leave the more valuable feature
unbuilt — so it is scope, not a footnote, and it ships *before* relaunch
(§4, Phase 5).

Stories 4 and 5 are not extras. A reload facility that only a menu item can
reach is unusable by the thing most likely to need it, and §0's non-goals
guarantee that some changes will always require a restart — so an unsupported
restart is a permanent hole in the story, not an edge case.

**Non-goals of this plan.** Reloading Weave *core* (`engine/`, `node/base`,
`canvas/`, `widgetcore/`) — the reload boundary is a plugin/library **suite**,
never the framework. Live-patching a node *while its `compute()` runs*.
Reloading code *into* another process. Hot-swapping port **types** already in
use by live traces (§3.9). Rolling a node *back* to an older class version
(files record what they need; the app ships one version of each class).

Note the shape of the first non-goal: core changes, port-type changes and the
`Enum`/dataclass identity hazards of §3.6 are permanently outside reload. That
is exactly why §3.11 exists. **Relaunch is not a stronger reload — it is the
fallback that makes reload's limits acceptable**, and it works by replacing
the process, never by reaching into one.

**Non-negotiable across all three:** a load never silently loses a node, a
connection, or user-entered widget data. Today it does — see §1.4.

---

## 1. What the code does today (verified)

**1.1 Registration is an import side effect; discovery is one-shot.**
`@register_node` populates the global `NODE_REGISTRY` at class-definition time
(`weave/registry/core.py:412`). Suites are scanned exactly once, when the
package is first imported: `library/__init__.py` calls
`import_node_tree(__name__)` (`weave/_discovery.py:78`), plugins opt in with
`import weave.plugins.silk`. Nothing re-scans, and nothing watches the
filesystem. **Adding a file to a running session is currently impossible.**

**1.2 The registry cannot forget, and re-registration corrupts the tree.**
`NodeRegistry.register` (`registry/core.py:62-87`) does:

```python
if name in self._flat_map:
    log.warning(f"Warning: Overwriting node type '{name}'")
self._flat_map[name] = cls          # replaces — correct
target_list = self._tree[category][subcategory]
if cls not in target_list:
    target_list.append(cls)          # APPENDS — the old class stays
```

The flat map replaces by name, but the category tree tests **object identity**.
A reloaded module defines a *new* class object, so the guard always passes and
the tree ends up holding both the stale and the fresh class. Menus are built
from `get_tree()` (`canvas/menu.py:431`), so the node would appear **twice**,
identically named, one of them dead. There is **no `unregister`** and no
change notification — the method list ends at `clear_icon_cache`
(`registry/core.py:403`).

**1.3 One thing is already right: the class map is rebuilt live.**
`default_registry_map()` (`canvas/undo_manager.py:39-46`) re-derives
`{class_name: cls}` from `NODE_REGISTRY` on **every call**, and
`canvas.spawn_node` passes it per command (`canvas/core.py:242`). So undo
commands and node spawning will see newly registered classes with no extra
work. Hot *load* has no stale-snapshot problem to solve.

**1.4 Saved graphs are class-name keyed, unversioned, and lossy on a miss.**
A node serializes as `{"id", "class", "state"}` (`canvas/serializer.py:_serialize_node`)
where `class` is `node.__class__.__name__`, and the file header carries a
*format* version only (`FORMAT_VERSION = "4.0"`, `canvas/serializer.py:96`) whose
own comment notes "the deserializer doesn't gate behaviour on version." On load:

```python
node_class = self.node_registry.get(cls_name)
if not node_class:
    log.warning(f"Unknown node class '{cls_name}' in saved data")
    return None          # canvas/serializer.py:349-352
```

The node is dropped. It is not in `node_map`, so **every connection touching it
is dropped too**, and the user gets one log line they will never see. Saving
that graph again writes the loss to disk permanently. *This is the single most
important defect in this document, and Phase 1 fixes it without any reload
machinery at all.*

**1.5 Everything migration needs already exists.** This is why the plan is
mostly assembly rather than invention:

| Need | Already there |
|---|---|
| Canonical per-node state | `get_state()` / `restore_state()` — position, ports, `widget_data` via WidgetCore, dataflow metadata (`node/base.py:988-1032`) |
| A "present but inert" node state | `NodeState.PASSTHROUGH` / `DISABLED` — user-selectable **and persisted** as `node_state` (`node/core.py:344`; `engine/enums.py`) |
| Downstream semantics when inert | `DisabledBehavior` (`USE_LAST_VALID` / `USE_NONE` / `USE_DEFAULT` / `PROPAGATE_DISABLED`) |
| Atomic multi-step graph edits | `CompoundCommand` + `AddNodeCommand` / `RemoveNodesCommand` / `AddConnectionCommand` (`canvas/undo_commands.py:147, 195, 252, 633`) |
| Idempotent port-type registration | `PortRegistry.register` returns the existing type on a duplicate name (`node/port_registry.py:257`) |
| Widget contract replacement | `register_mirror_contract(..., force=True)` and `unregister_mirror_contract` (`panel/mirror_contracts.py:368, 377`) |
| Restore without spurious signals/undo | `WidgetCore.suppress_signals()`, `EvaluationContext.restore_batch()` (`canvas/serializer.py` module doc) |
| Qt-free test path | `HeadlessNode` on the same `DataFlowCore` (`engine/headless.py`) |

---

## 2. The three problems are one mechanism

| | Old thing | New thing | Boundary crossed |
|---|---|---|---|
| Hot load | *(nothing)* | new class | registry only |
| Hot reload | live instances of class v1 | class v2 | **code** |
| Version compat | saved state of class v1 | class v2 | **file** |

Rows 2 and 3 differ *only* in where the old side comes from — a live node, or a
dict on disk. Both reduce to:

> **snapshot → decide compatibility → produce state the new class accepts →
> instantiate → restore → reattach connections → report the outcome.**

Build that swap **once**, as a Qt-free function over `(state, from_version,
to_class)`, and hot reload becomes "snapshot the live node first" while version
compat becomes "the snapshot came from the file". Hot load is the same
machinery with the migration step skipped.

The corollary sets the build order: **§Phase 1 (versioning) is worth shipping
alone**, because it fixes the real data-loss bug, and it leaves reload as a
thin layer on top rather than the other way round.

---

## 3. Design

### 3.1 Version metadata on the node class

Three additive class attributes; every existing node stays valid because the
defaults describe today's behaviour.

```python
class MyNode(ActiveNode):
    node_version: ClassVar[int] = 3          # bump on ANY state-shape change
    node_state_api: ClassVar[int] = 2        # bump ONLY on a breaking state change
    node_supersedes: ClassVar[tuple[str, ...]] = ("OldMyNode",)   # renames

    @classmethod
    def migrate_state(cls, state: dict, from_version: int) -> dict | None:
        """Return state this class can restore, or None if impossible."""
```

- **`node_version`** — a monotonic **int**, not semver. Two integers compare
  without a parser, and the only question the loader ever asks is "older,
  same, or newer". Default `1`.
- **`node_state_api`** — the *compatibility* number. `node_version` may bump
  freely (behaviour, layout, docs); `node_state_api` bumps only when old state
  can no longer be restored as-is. **A file is compatible iff its
  `state_api` equals the class's**; anything else routes to `migrate_state`.
  This separation is what keeps routine edits from scaring users with
  migration banners.
- **`node_supersedes`** — old class names this class adopts, so a rename is a
  migration rather than a disappearance. Resolved through a registry index
  built at registration time (§3.4).
- **`migrate_state`** — a `@classmethod`, deliberately *on the node class*
  rather than in a central migration table: the person changing the state
  shape is the person who knows the mapping, and a plugin ships its own
  migrations with its own code. Returning `None` means "cannot" and is a
  first-class answer (→ DEGRADED, §3.2), not a failure.

The saved node record gains two keys (both optional on read, so existing files
load unchanged):

```json
{ "id": "...", "class": "MyNode", "version": 3, "state_api": 2, "state": { ... } }
```

### 3.2 The compatibility ladder — five outcomes, all visible

Every restored node resolves to exactly one, and the outcome is **reported to
the user in one summary, not one log line per node**:

| Outcome | When | What happens | Node state |
|---|---|---|---|
| **EXACT** | class found, `state_api` equal | normal restore | NORMAL |
| **COMPATIBLE** | `state_api` equal, `node_version` differs | normal restore; counted in the summary, no banner | NORMAL |
| **MIGRATED** | `state_api` differs, `migrate_state` returned a dict | restore migrated state; node badged "migrated from vN" until the next save | NORMAL |
| **DEGRADED** | `state_api` differs and `migrate_state` returned `None` / raised | node instantiated, **original state kept verbatim**, ports rebuilt from the saved port list | **PASSTHROUGH** or DISABLED (§3.3) |
| **MISSING** | class name unknown, no `supersedes` match | **GhostNode** placeholder (§3.3) | DISABLED |

Rules that make this trustworthy:

- **A file never loses a node or an edge.** DEGRADED and MISSING both produce a
  real graph item carrying the original state and the original port list, so
  connections still resolve and a re-save is lossless. This is the direct fix
  for §1.4.
- **Degraded ≠ deleted.** The default for DEGRADED is `PASSTHROUGH` **when the
  saved port list makes it plausible** (at least one input and one output whose
  datatypes are mutually castable via `PortRegistry.get_converter`), else
  `DISABLED`. Passthrough on an unrelated-typed node would inject garbage
  downstream; disabled is the honest answer.
- **`DisabledBehavior` decides the downstream story** and is already persisted,
  so a graph author can pre-declare "if this node ever goes inert, feed
  downstream the last valid value" — existing mechanism, new use.
- **Never auto-save over a degraded load.** A graph containing DEGRADED or
  MISSING nodes is marked dirty-but-protected: saving requires an explicit
  confirmation that names the affected nodes. (Silent re-save is how the
  current bug becomes permanent.)

### 3.3 `GhostNode` — the placeholder that keeps the file honest

A single framework node class (`weave/node/ghost.py`, registered but hidden
from menus) that stands in for an unresolvable class:

- **Rebuilds its ports from the saved `inputs`/`outputs` state**, with the
  saved names and datatypes, so `_restore_connections` finds every port it
  looks for and the wires survive.
- **Holds the original `class`, `version`, `state_api` and the entire opaque
  `state` dict**, and re-emits all of it verbatim from `get_state()` — so
  save → load → save is byte-stable, and installing the missing plugin later
  and reloading restores the real node with its data intact.
- Renders visibly distinct (ghosted header, `?` badge, tooltip naming the
  missing class and the plugin it came from when the file records one) and sits
  in `DISABLED`.
- Refuses to compute and is excluded from evaluation, which `DISABLED` already
  arranges.

**The file records the suite, not just the class name** *(settles §7 q2)*.
`_serialize_node` writes `id` and `class` only (`canvas/serializer.py:173-190`),
and the registry is keyed by the bare `cls.__name__` with a warning-only
overwrite on collision (`registry/core.py:76-80`). Inside one repo a collision
is unlikely; with a user plugin directory (Phase 2) and machine-authored
suites (Phase 6) two suites defining `TextNode` is the expected case, not the
exotic one. So Phase 1 writes `"suite"` alongside `"class"`, derived at save
time from `cls.__module__` — never authored, never a new thing for a node
author to maintain. Old files stay loadable because `_restore_node` reads
`class` and ignores unknown keys (`canvas/serializer.py:344-350`), and new
files stay loadable by old builds for the same reason. Resolution remains
name-first with the suite as **disambiguator and diagnostic**: it turns
"class `TextNode` unknown" into "install `weave.plugins.foo`", which is the
sentence Phase 2 can act on. Cheap now, impossible to backfill later — every
file saved without it is permanently ambiguous.

Ghosts are also the **hot-load payoff**: install the plugin, hot-load it, and
Phase 2's "rehydrate ghosts" pass turns every matching ghost into the real
node in one undoable command.

### 3.4 Registry lifecycle (Phase 0, no behaviour change)

Add to `NodeRegistry`:

- `unregister(cls_or_name)` — removes from `_flat_map` **and** from the
  category tree.
- `replace(old_cls, new_cls)` — atomic unregister+register preserving tree
  position, used by reload.
- **Fix the tree duplicate** (§1.2): match by `__name__`, not identity —
  `target_list = [c for c in target_list if c.__name__ != name] + [cls]`.
- `generation: int` — bumped on any mutation; a cheap "did anything change"
  check for caches.
- `registry_changed` notification. The registry is intentionally Qt-free, so
  this is a plain callback list (`add_listener`), with the Qt layer adapting it
  to a signal. Menu construction (`canvas/menu.py:431`) and any node-picker
  UI subscribe and rebuild.
- `_supersedes_index: dict[str, NodeCls]` built during `register` from
  `node_supersedes`, so a rename resolves in O(1) at load time.

### 3.5 The swap — one function, three callers

```python
# weave/engine/migration.py  — Qt-free
def resolve_node(cls_name, version, state_api, state, registry) -> Resolution
# Resolution = (outcome, target_cls | None, migrated_state, note)
```

`resolve_node` is pure: no Qt, no canvas, fully unit-testable against
`HeadlessNode`. It is called by (1) the serializer on load, (2) hot reload for
each live instance, (3) the ghost-rehydration pass.

The Qt-side application of a `Resolution` to a *live* node — used by reload —
is one sequence, wrapped in a single `CompoundCommand` so the user can undo the
whole reload with one Ctrl+Z:

1. **Quiesce.** Refuse the swap while the node is `COMPUTING`; cancel via its
   `CancellationToken` and wait for the eval fence (the pattern
   `canvas/undo_manager.py:48-53` already uses), with a timeout that aborts the
   reload rather than forcing it.
2. **Snapshot** `get_state()` + the node's connection tuples
   (`(src_uid, src_port, dst_uid, dst_port)` — the shape the undo commands
   already speak).
3. **Detach** traces (`RemoveConnectionsCommand` semantics).
4. **Remove** the old instance; **instantiate** the new class; force the
   original `unique_id` **before** `restore_state` (the serializer already
   documents why — `canvas/serializer.py:_restore_node`).
5. **Restore** migrated state under `WidgetCore.suppress_signals()` and inside
   `EvaluationContext.restore_batch()`.
6. **Reattach** each connection **re-validated against the new port set**: a
   port that vanished, or whose datatype no longer accepts the source, is
   dropped *individually and reported by name* rather than silently.
7. **Re-run the post-scene geometry refresh** (`canvas/serializer.py` does this
   for restored nodes and documents why the clone path doesn't need it).
8. Mark dirty; let normal evaluation resume.

Panel mirrors and dock bindings hold node references, so the swap must go
through `canvas.remove_node` / `add_node` (which emit `node_removed` /
`node_added`, `canvas/core.py:218-233`) and never through raw
`addItem`/`removeItem` — the listener set is exactly why those signals exist.

### 3.6 Module reload mechanics

- **Unit of reload is a suite** (`weave.plugins.silk`, `weave.library.code`),
  never a single file, because a suite's `nodes/` modules import its
  `functions/` and `widgets/` and a partial reload leaves mixed generations.
- **Order:** invalidate caches (`importlib.invalidate_caches()`), then reload
  leaves-first — `functions/` and `widgets/` before `nodes/` — so node modules
  bind the new helper objects. Deleting the suite's modules from `sys.modules`
  and re-importing the package is more predictable than `importlib.reload` per
  module, and it is what makes *new* files appear (reload of a package does not
  re-scan it).
- **Dry run first.** Import the candidate suite into a **throwaway registry**
  (a fresh `NodeRegistry` instance passed via a context flag) and only commit if
  every module imports and every declared node class constructs once. A syntax
  error in a plugin must never leave the session with a half-registered suite —
  `_discovery` already isolates and reports per-module failures, and the dry run
  turns that into an all-or-nothing gate.
- **What survives reload and must be handled explicitly:** old class objects
  live on inside existing instances (that is what §3.5 fixes); `PortRegistry`
  entries are idempotent by name and **must not be re-created with new
  `type_id`s** (they aren't — `register` returns the existing type); mirror
  contracts are keyed by widget *type*, so a reloaded widget class needs
  `unregister_mirror_contract(old)` + `register_mirror_contract(new,
  force=True)`; module-level singletons and caches in the suite are reborn
  empty, which is correct but must be documented for plugin authors.
- **User suites are loaded explicitly, never by `sys.path`** *(settles §7
  q5)*. `import_node_tree(pkg)` (`PLUGIN_STRUCTURE_PLAN.md` §4) needs an
  importable package, and the cheap way to give `~/.weave/plugins/<name>` one
  is a `sys.path` entry — which is the wrong way. A path entry makes *every*
  file in a user-writable directory ambiently importable and able to shadow a
  stdlib or `weave` module name by accident; it also hands every future
  `import` in the process authority over a directory a Silk agent can write
  (§3.10, and Silk `OPEN_TOPICS` G21). Instead each suite is loaded by
  `importlib.util.spec_from_file_location` under a reserved package prefix
  (`weave_user_plugins.<name>`), registered in `sys.modules` under that name
  and nothing else. Explicit loading is also exactly what the §3.10
  subprocess validator needs — import *one* named suite from *one* path — so
  the loader is written once and both callers use it.
- **Hard limits, stated up front.** Reloading a module that defines an `Enum`
  or a dataclass used in `isinstance` checks elsewhere produces two
  incompatible types with the same name — the classic reload hazard. Weave's
  cross-suite contracts are `Protocol`/duck-typed (`contracts.py`), which
  mostly avoids this, but the rule for plugin authors is: **shared types belong
  in the framework or in a non-reloaded module**, and the linter can enforce it
  (`weave_lint/`).

### 3.7 Widgets

Widgets are not separately registered — they reach the app through the node
modules that import them (`_discovery` docstring), so widget hot-load is
implied by node hot-load. Two concrete obligations: the mirror-contract
re-registration above (§3.6), and rebuilding open **dock mirrors** for any
swapped node, since a mirror clones a *live widget instance*
(`panel/mirror_contracts.py`). Simplest correct behaviour: close and reopen the
affected mirrors as part of the swap's compound command.

### 3.8 Safety rails

- Reload is **opt-in per suite** and off by default; a "Developer mode" toggle
  enables the file watcher (§Phase 4).
- Reload is **refused while any node of that suite is COMPUTING** and while a
  drag/connection interaction is in flight (`canvas/interaction_router.py`).
- Every reload is **one undoable compound command**, and the undo stack is
  *not* cleared — but commands referencing a class that no longer exists must
  degrade to a no-op rather than raise (`AddNodeCommand.redo` already logs and
  returns when the class is missing, `canvas/undo_commands.py:218`).
- Every load, hot-load and reload ends with **one user-facing summary**: counts
  per outcome, and an expandable list naming each non-EXACT node. Silence is
  what made §1.4 survive this long.

### 3.9 Out of scope, deliberately

Changing a **port type's** `type_id` or its cast graph under live traces. The
`PortRegistry` persists custom type IDs across restarts precisely so IDs stay
stable (`node/port_registry.py` persistence section); a suite that renames a
port type must ship a `node_supersedes`-style migration for it, and until that
exists, a changed port type is a restart.

### 3.10 The programmatic surface — reload as an API, not a button

Everything above reads as though a human clicks. The moment a *caller* wants
to load code — a build script, a test, or an agent that just wrote a node
(`plugins/silk`, its spec §19) — three properties stop being optional.

**1. The report is the return value.** `load_suite(name)`, `reload_suite(name)`
and `list_suites()` each return a `SuiteReport` dataclass, JSON-serialisable:
per-outcome counts, the per-node records the §3.8 summary already renders, and
on failure the module that failed plus its traceback text. The panel renders
it; a tool serialises it. A caller that has to scrape the log has no error
handling, and §1.4 is the standing proof that log-only failure reporting is
how defects survive for years.

**2. Main-thread affinity is declared and checked.** The swap touches
`QGraphicsScene`; callers on worker threads must marshal (Silk generalises
D49's seam into a `MainThreadCall` for exactly this). Weave's obligation is to
**assert** the affinity — `QThread.currentThread() == qApp.thread()`, raise
otherwise — so a wrong-thread call from a plugin fails at the seam, loudly,
instead of corrupting the scene somewhere later.

**3. Failure leaves the session untouched, contractually.** §3.6's dry run
already makes reload all-or-nothing; the API states it as a guarantee, because
it is the property that makes an automated *write → verify → load* loop safe
to run at all: **the worst outcome of bad generated code is a failed call
carrying a traceback**, which is also the feedback the generator needs.

**Validation belongs in a subprocess.** An uncomfortable fact §3.6 states but
does not act on: a dry-run import still *executes* the candidate's top-level
code in this process. For a human reloading their own plugin that is fine. For
machine-authored code it is not — top-level code can segfault Qt, hang, spawn
threads, or hold handles, and a "validation" step that can kill the session is
not validation. So the machine path validates out-of-process:
`python -m weave.tools.validate_suite <name> --json` under a `spawn` context
with a timeout, returning the same `SuiteReport`. One interpreter start buys
crash isolation, and the same entry point serves the pre-relaunch check
(§3.11) and the CI job (§5.4). The in-process dry run stays for the human path.

**Reload is a capability, not ambient authority.** A suite must not be able to
reload another suite by importing the registry. `reload_suite` takes a
capability handle issued by the host; a suite receives one for itself and for
suites under the user plugin dir, never for core (§0) and never for another
vendor's plugin. Without this, "hot reload" quietly becomes "any plugin can
replace any other plugin's classes at runtime".

### 3.11 Relaunching Weave from inside Weave

Today the remedy for a core change is "quit, and start it again by hand",
which silently costs the session: open graph, unsaved edits, window layout,
which panels were open. Relaunch makes that a supported operation — **the app
restarts itself and comes back with the same session** — and by being process
*replacement* it is the one mechanism with no reload hazards at all: a clean
interpreter has no mixed generations, no stale `Enum` identities, no leaked
handles.

**The sequence is the design; each ordering rule prevents a specific failure.**

| # | Step | Rule |
|---|---|---|
| 1 | Request | menu item, or programmatic; carries a `reason` string shown to the user |
| 2 | Quiesce | refused while any node is COMPUTING or an interaction is in flight — the §3.8 rule, unchanged |
| 3 | Snapshot | write a session snapshot (§3.12) — nodes, edges, unsaved edits, the dirty flag, the original file path, window/dock layout — with `reason: "relaunch"` |
| 4 | Validate | if the relaunch exists *because* new code was installed, run §3.10's subprocess validator first; a suite that fails is **quarantined in the handoff** rather than allowed to block the restart |
| 5 | Release | every registered participant releases exclusive resources (protocol below) |
| 6 | Spawn | `subprocess.Popen([sys.executable, *sys.orig_argv[1:]])`, detached, `WEAVE_RELAUNCH_HANDOFF=<path>` in the environment (`sys.orig_argv` is 3.10+; the project targets py312, `pyproject.toml:11`) |
| 7 | Handshake | the parent waits, bounded, for the child to report *ready* |
| 8 | Exit | only then `QApplication.quit()` — the normal `aboutToQuit` path |

- **Release before spawn.** `_PoolManager` holds a `spawn` multiprocessing pool
  (`node/multiprocess_bridge.py`), and Silk's `GGUFModelPool` runs
  `python -m llama_cpp.server` as a child process holding model weights and a
  port (`plugins/silk/functions/model_pool.py:180-235`). Overlapping processes
  mean double VRAM, orphaned servers, and — with the Macrame ledger — two
  writers on a file whose entire concurrency model is one write actor per
  process.
- **Handshake before exit.** A child that dies on startup (bad plugin, missing
  dependency) must leave the old session **alive**, with an error. Fail-closed,
  the same default the rest of the system uses.
- **The handoff is not the user's file.** Relaunch never auto-saves over
  `whatever.weave`. Unsaved edits travel *inside* the handoff and the dirty
  marker travels with them: a restart preserves "you have unsaved changes", it
  does not resolve it on the user's behalf.
- **The handoff is a session snapshot, not a relaunch-only file** *(settles
  §7 q7)*. All three consumers want the identical payload, so there is one
  writer/reader pair and three triggers — specified in §3.12, which ships
  first. Relaunch's only additions are `reason: "relaunch"` and naming the
  file in the child's environment.
- **Phase 1 is a hard prerequisite.** Every relaunch is a save→load round trip
  through the same serializer, so §1.4's silent node-and-connection loss would
  fire on *every restart*. Relaunch shipped before Phase 1 is a data-loss
  feature.

**The release protocol generalises something that already works.**
`setup_multiprocessing_cleanup(app)` wires `_PoolManager.shutdown(graceful=True)`
to `aboutToQuit` with an `atexit` emergency tier
(`node/multiprocess_bridge.py:251-263`) — a two-tier strategy, already proven
against Qt teardown. Generalise it into a `ShutdownRegistry` of participants
exposing `release(timeout) -> bool`, called in reverse registration order with
the same graceful→forceful escalation. Relaunch calls it explicitly before
spawn; ordinary quit calls it from `aboutToQuit`. **One protocol, two
triggers** — and a resource that is wrong to leak on relaunch is equally wrong
to leak on quit, so the work is shared rather than duplicated.

**The loop guard is not optional.** The handoff records `relaunch_count` and
`spawned_at`. If a child relaunches within N seconds and the count exceeds a
small k, the next process starts **clean**: no auto-load of any suite named in
the handoff's `quarantine` list, and a visible report saying which and why.
Without it, auto-load plus one crashing plugin equals an application that
cannot boot, whose only remedy is hand-editing JSON — and machine-authored
plugins make that outcome ordinary rather than exotic.

**Who may trigger it.** A human, always. A programmatic caller *requests*:
`request_relaunch(reason)` returns **queued** and never blocks, because a
relaunch destroys the calling thread and a mid-run relaunch has no coherent
semantics. Weave owns the queue and the human confirmation; the caller's own
turn-boundary discipline is its business (Silk states its side at spec §19
D79).

**Model-server handover — an option, deliberately deferred.** Silk's GGUF
server is a *separate* process behind an HTTP endpoint, so the handoff could
carry its base URL and let the child adopt it instead of reloading weights,
turning a 30-second restart into a 3-second one. It requires the server to
survive the parent (its own process group, skipped `cleanup()`) and the child
to health-check with a fallback. Not in the first build: an orphaned server
holding VRAM after a *failed* relaunch is worse than a slow start (open
question 9).

**Non-goals of relaunch.** Preserving live Python object state — it is a new
process, and the graph plus the ledger are the continuity. Restarting into a
different interpreter or virtualenv. Becoming a supervisor or daemon (open
question 8).

### 3.12 Session snapshots — autosave, crash recovery, and the handoff

One artefact, one writer, one reader, three triggers. Autosave writes it on a
timer, relaunch writes one and names it in the child's environment (§3.11),
and startup reads any snapshot whose owning process died.

**First, the thing that does not exist yet: a dirty flag.** Verified — there
is no modified/dirty/unsaved tracking anywhere in the app; no
`setWindowModified`, no flag on the canvas, no check in
`canvas/commands/file_ops.py`. Weave will currently let you close a window
with an hour of unsaved work in it and say nothing. Every part of this section
depends on knowing whether the session differs from what is on disk, so the
flag is built here rather than assumed. It is derived, not maintained by hand:
the `UndoManager` already has the single funnel every graph mutation passes
through (`push()`, `canvas/undo_manager.py:208`), so **dirty = (current undo
depth ≠ the depth at the last save/open)** — the `QUndoStack` clean-index
idea, which has the property that undoing back to the saved state correctly
reports *clean* again. Save and open set the mark; nothing else has to
remember anything.

**The payload.** A single JSON object:

| Field | Why |
|---|---|
| `graph` | the `GraphSerializer` output, verbatim — the same bytes a save would write |
| `origin_path` | the user's file, or `null` for a never-saved session |
| `dirty` | whether `graph` differs from `origin_path`'s contents |
| `view` | viewport, window geometry, dock layout — already serialised for `view` (§`_serialize_view`) |
| `reason` | `"autosave"` / `"relaunch"` / `"quarantine"` — what wrote it, shown in the recovery prompt |
| `pid`, `written_at`, `weave_version` | ownership and staleness |
| `quarantine` | suites the next start must not load (§3.11's loop guard) |

**Where it lives.** `~/.weave/sessions/<session-id>.json`, never beside the
user's file: a sibling `.weave.autosave` pollutes the user's directory, breaks
on read-only or synced folders, and turns "recover" into a question about a
file the user can see and did not create. The `<session-id>` is per *window*,
so two open Weave windows never fight over one file.

**Writing.** Atomic, by the pattern the codebase already uses — write `.tmp`,
`Path.replace()` (`node/port_registry.py:153-169`) — because the whole point
is surviving a process that stops mid-write. Autosave is debounced off the
dirty signal (idle-triggered, with a ceiling — e.g. 2 s idle or 30 s elapsed)
rather than periodic, so a session nobody is touching writes nothing. It runs
on the main thread and never during an open undo macro (`begin_macro` /
`end_macro`) — a snapshot of a half-applied compound edit is worse than no
snapshot. It does **not** wait for compute: workers mutate node *values*, not
graph structure, and a snapshot taken mid-compute restores a graph that simply
recomputes.

**Detecting a crash.** Clean shutdown deletes the snapshot — registered as a
`ShutdownRegistry` participant (§3.11), so quit, relaunch and crash all go
through the one teardown path. Therefore **a snapshot that still exists at
startup means the process that owned it did not shut down cleanly**, which is
the whole test: no heartbeat file, no lock, no timer. `pid` and `written_at`
only sharpen the message ("from 14:32, 40 minutes ago"), and a snapshot whose
`pid` is still alive belongs to a *running* second window and is skipped.

**Recovery is offered, never performed.** At startup, present each recoverable
session with its `origin_path`, its age and its `reason`, and three choices:
**Recover** (load the snapshot, restore the dirty mark, leave `origin_path`
untouched on disk), **Open the saved file instead** (the last clean state),
**Discard**. Fail-closed and never surprising: recovery never writes to the
user's file, and declining costs nothing but the snapshot. Recovery after a
relaunch is the same path with the prompt suppressed — the user asked for it
and the answer is implicit.

**Prerequisites and limits.** Phase 1 is load-bearing here for the same reason
as in §3.11: every snapshot is a save→load round trip, so §1.4's silent node
loss would fire on every recovery, and a snapshot containing ghosts must
recover *ghosts* rather than silence. Not preserved, and said plainly: the
**undo history** (the snapshot restores a state, not a past), live Python
object state inside nodes, and in-flight computes — all of which recovery
restarts rather than resumes. Retention is the newest snapshot per session
plus a small ring of previous ones, pruned on clean exit; snapshots are not
version control and are not a backup of the user's file.

---

## 4. Phases

> **Status.** All six phases have shipped.  Phase 0:
> `weave/registry/core.py` (`unregister`/`replace`, `generation`,
> listeners, the maintained supersedes index).  Phase 1:
> `weave/engine/migration.py`, `weave/node/ghost.py`, the serializer's
> version/suite keys, the load summary and protected re-save, and
> WV520-WV522 with `weave_lint/node_state_manifest.json`.  Phase 2:
> `weave/engine/suite_loader.py` (discovery, dry run, commit),
> `weave/canvas/rehydrate.py`, `weave/canvas/plugin_manager.py` and
> `cmd_manage_plugins` / `cmd_load_suite`.  Phase 3:
> `suite_loader.reload_suite` (module stash-and-restore, mirror-contract
> cleanup), `weave/canvas/hot_reload.py` (quiesce, the swap, port
> reconciliation, the one undo step) and the Plugin Manager's Reload
> button / `cmd_reload_suite`.  Phase 4:
> `weave/canvas/suite_watcher.py` (opt-in, debounced, per suite) behind
> the Plugin Manager's "Reload on save", `.github/workflows/checks.yml`
> running ruff, the node linter against `weave_lint/baseline.json`, and
> the tests, plus the load/reload/versioning sections of
> `docs/WRITING_A_PLUGIN.md`.  Phase 5: the derived dirty flag on
> `UndoManager`, `weave/engine/session_snapshot.py`,
> `weave/engine/shutdown.py`, `weave/canvas/session.py` (autosave, the
> modified marker, the close guard) and `weave/canvas/recovery.py`,
> documented in `docs/SESSION_PERSISTENCE.md`.  Phase 6: the JSON
> surface on `SuiteReport` (tracebacks included) plus `list_suites`,
> `weave/engine/capability.py`, the main-thread assertion in
> `hot_reload`, `weave/tools/validate_suite.py` with
> `weave/engine/validation.py`, and relaunch —
> `weave/engine/relaunch.py` (spawn, handshake, loop guard) with
> `weave/canvas/relaunch.py` (the sequence) and
> `cmd_validate_suite` / `cmd_restart_weave`.
>
> **Since the phases (2026-09-02).**  Five things the phase list left
> as prose rather than code, now closed:
>
> * **The shutdown registry has its real participants.**  Phase 5 shipped
>   it with one, so its two guarantees — ordering between owners, and
>   release on the *relaunch* path rather than only on quit — did not
>   reach the things that hold hardware.  `_PoolManager` (lazily, on
>   first use) and Silk's `GGUFModelPool` (once the server answers)
>   register themselves, and `_PoolManager.shutdown` now reports whether
>   workers stopped of their own accord instead of returning None for
>   every outcome.  Step 4 of §3.11 actually releases something.
> * **`weave/bootstrap.py`** — `install_weave(app, window, canvas)` is
>   the startup sequence §3.11 and §3.12 require, as code: handlers,
>   handoff *or* crash recovery, autosave, suites minus the quarantine,
>   `report_ready`.  Each ordering prevents a specific silent failure,
>   and a document cannot enforce one.  It also connects the relaunch
>   request queue to `cmd_restart_weave`, which was until then a place
>   requests went to be forgotten.
> * **Approved plugins come back.**  `install_weave` gained one more
>   step after the named suites: `_load_pinned`, which asks Silk which
>   agent-authored suites a human already approved and loads the ones
>   whose files are byte-for-byte what was approved (Silk's
>   `functions/suite_pins.py`, spec §22 q10).  The policy is Silk's and
>   stays there — Weave only asks, and only when Silk is in the session
>   — because the pin is *authority*, and the pin file lives outside
>   every sandbox root for the same reason grants do.  A quarantined
>   suite is never in that list, and a failure to read the pins loads
>   nothing rather than failing the start.
> * **The viewport travels.**  `GraphSerializer._serialize_view` /
>   `_restore_view` were placeholders, so the `view` section of every
>   save, snapshot and handoff was empty: §3.12's artefact restored the
>   graph and not the user's place in it.  Zoom plus the scene point at
>   the centre of the view — not the transform, which would tie the file
>   to the window size it was written at.
> * **Every owner is on the registry, and the list is written down.**
>   Phase 6's brief said "pools, model servers and ledger handles"; the
>   last two arrived on 2026-09-02.  The shared-memory segments moved
>   off one `atexit` unlink *per segment* — which kept a dead callback,
>   and through it a live handle, for every buffer the process ever
>   created, and ran only at exit, never before a relaunch spawned the
>   process that would inherit the names.  The task ledger turned out
>   not to be an unlink at all but a *writer right*: `release` closes a
>   process-wide gate and waits out the write in flight, so a relaunch
>   cannot put a second writer over a live transaction, and a write
>   afterwards is a `LedgerClosed` refusal rather than a half-rendered
>   plan.  Answers question 11; `SESSION_PERSISTENCE.md` now names all
>   four owners and what each one is on the registry *for*.
> * **A shutdown says why, and asks before it interrupts.**  Two
>   additions the owners turned out to need once they were on the
>   registry.  `run(reason=...)` is recorded before anything is
>   released, because "the plan was not modified" describes a quit and
>   a relaunch equally and only one of them means the caller should
>   stop: a relaunch's refusal is `retryable`, and the task tools
>   return it as a result rather than raising, an agent having nowhere
>   to put a traceback.  And a participant may answer `busy()`, which
>   step 2 of §3.11 consults — refusing a restart while a plan write is
>   in flight, the same way it already refuses one while a node is
>   computing.  Shutdown itself never asks; a process on its way out
>   does not get to wait.  Answers question 13.
>
> Still open, and tracked rather than hidden: `docs/SESSION_PERSISTENCE.md`
> names the two honest limits (pid reuse; a failed spawn leaves the
> surviving session already released), and `--no-construct` has no
> caller yet.


**Phase 0 — registry hygiene.** `unregister` / `replace`, the tree
duplicate-append fix, `generation`, change listeners; menus subscribe.
*No user-visible behaviour change.* Acceptance: registering a same-named class
twice leaves exactly one tree entry; menu rebuilds on notification.

**Phase 1 — versioning & lossless load** *(ships alone; highest value)*.
`node_version` / `node_state_api` / `node_supersedes` / `migrate_state`, with
`= 1` defaults on `BaseControlNode` so no existing node file is touched;
`resolve_node`; serializer writes and reads the two new keys; `GhostNode`;
the five-outcome ladder; the load summary; protected re-save. **Plus the
`"suite"` key** (§3.3) — trivial to write, impossible to backfill.
**Plus the lint rules and the state manifest (§5)** — WV520, WV522, then
WV521, because an unenforced version field manufactures confidence (§5.4).
Acceptance: a graph referencing an unknown class round-trips save→load→save
byte-identically in its unknown parts, with every connection intact — the
current failure (§1.4) reproduced first as a regression test.

**Phase 2 — hot load.** `NodeRegistry.load_suite(name)` performing the dry-run
import and commit; a Plugin Manager panel listing discovered-but-unloaded
suites (scan `weave/plugins/*` plus a user plugin dir, e.g.
`~/.weave/plugins`, loaded explicitly per §3.6 rather than via `sys.path`);
ghost rehydration pass after a successful load.
Acceptance: drop a new plugin folder in, click Load, place its node, and
rehydrate a ghost from a previously-degraded file — no restart.

**Phase 3 — hot reload.** Suite reload (§3.6) + the live-instance swap (§3.5)
as one compound command; quiesce and refusal rules; mirror rebuild.
Acceptance: edit a node's `compute()` and its widget layout, reload, and every
existing instance on the canvas keeps its position, widget values and
connections while running the new code; Ctrl+Z restores the previous session
state.

**Phase 4 — developer ergonomics.** Opt-in file watcher (debounced, suite-
scoped) driving Phase 3; reload button per suite in the Plugin Manager; a CI
job running `weave_lint` so §5's manifest rules are enforced rather than
merely available; docs in `WRITING_A_PLUGIN.md`.

**Phase 5 — session snapshots: autosave & crash recovery** *(§3.12)*. The
derived dirty flag off `UndoManager`'s clean index and the window-title
marker; the snapshot payload, its atomic writer and its reader; debounced
autosave; deletion on clean shutdown via the `ShutdownRegistry` (built here,
used by Phase 6); the startup recovery prompt. Ships without any part of
relaunch and is worth more than it — it is the difference between a crash
costing an hour and costing nothing. Acceptance: kill the process with the
task manager mid-edit, restart, and be offered the session back with the
dirty mark intact and the user's file untouched; close a modified session and
be *asked*, which today does not happen at all.

**Phase 6 — programmatic surface & relaunch** *(§3.10, §3.11; the machine-facing
half)*. `SuiteReport` as the return value of every load verb; the
`validate_suite` subprocess entry point; the capability handle; the
main-thread assertion. Then the release protocol — Phase 5's
`ShutdownRegistry` grown to generalise `multiprocess_bridge`'s two-tier
cleanup over pools, model servers and ledger handles — plus spawn +
handshake + loop guard, and a "Restart Weave" menu item carrying its reason.
Relaunch's snapshot is Phase 5's, unchanged but for its `reason`.
Acceptance: edit something in `engine/` (a deliberate non-goal of reload),
click Restart, and come back to the same graph with unsaved edits intact and
the dirty marker still set; separately, a child that fails to start leaves the
parent alive, reports why, and discards nothing.

---

## 5. Linter enforcement (`weave_lint`)

**There is no version check today, general or otherwise — the concept does not
exist in the codebase.** Verified: `REQUIRED_CLASSVARS`
(`weave_lint/node/model.py:51`) is exactly seven entries — `node_class`,
`node_subclass`, `node_name`, `node_description`, `node_tags`, `node_icon`,
`vertical_size_policy` — and WV103 checks that list and nothing else. No rule,
model field, or runtime path reads a version attribute anywhere.

The closest existing rules are the right neighbours, which is where the new
ones belong: **WV505** (`restore_state()` must restore under
`suppress_signals()`) and **WV506** (`get_state()` override without a matching
`restore_state()`) — §5 *lifecycle / state*, `weave_lint/node/rules.py:878-900`.
WV506 in particular already encodes the principle the version rules extend:
*the two halves of persisted state must be maintained together.*

**Yes, both are needed — but they are two different kinds of rule**, and only
one of them is cheap. A declaration rule reads one file. "The state shape
changed without a version bump" is a claim about **two revisions**, and a
linter sees one. That is the whole design problem of §5.2.

### 5.1 What the linter can already see

The node model captures every input a state fingerprint needs, so no model
work is required (`weave_lint/node/model.py`):

| Model field | Carries | Used for |
|---|---|---|
| `ClassInfo.inputs` / `.outputs` (`GraphPort`) | port `name`, `datatype`, lineno | graph port shape |
| `ClassInfo.registered` (`RegisteredPort`) | `name`, `role`, `datatype`, `policy` | the `widget_data` keys |
| `ClassInfo.classvars` | every `X: T = v` / `X = v` as its AST node | reading `node_version` / `node_state_api` and checking their types |
| `ClassInfo.methods` | `MethodInfo` incl. the `ast` node | detecting and hashing `get_state` / `restore_state` overrides |
| `ClassInfo.bases_resolved` + `effective_classvars()` | own + inherited classvars | inherited defaults count as declared |
| `ProjectIndex.class_infos` | every node class project-wide | `node_supersedes` collision checks |

Adding rules is a one-function change by design — `@rule(code, name, section,
strict, relaxed, loose)` appends to `RULES` and "no other module in the package
needs to change" (`weave_lint/node/rules.py` module doc).

### 5.2 The three rules

**WV520 — version metadata is coherent** *(static, single file, cheap)*.
Severity E / W / INFO, matching WV103.

Deliberately **not** "every node must declare a version": Phase 1 puts
`node_version = 1` / `node_state_api = 1` on `BaseControlNode`, so
`effective_classvars()` satisfies a presence check for all 100 registered
node classes without a single file being edited — which would make a presence
rule fire everywhere on day one and then never say anything useful again.
What WV520 checks instead:

- Both attributes, where declared, are **`ClassVar[int]`, literal, `>= 1`**.
  A string version (`"1.2"`) is the likely mistake and is an error, because
  the loader compares integers.
- **A node that overrides `get_state` or `restore_state` must declare
  `node_state_api` explicitly on its own class.** Those are the nodes whose
  persisted shape is *not* derivable from the framework, so their author is
  the only person who can own the number. Measured: **16 of 100** node classes
  (19 files declare `restore_state`) — a targeted requirement, not a
  codebase-wide edit.
- `node_state_api > 1` requires a `migrate_state` classmethod; a
  `migrate_state` with `node_state_api == 1` is dead code (warning).
- `node_supersedes` entries must not name a **currently registered** class
  (`ProjectIndex.class_infos`) — that is a rename colliding with a live node,
  and it silently hijacks the other node's saved graphs.

**WV521 — the state shape changed but `node_state_api` did not** *(the rule
that actually protects users; needs a manifest — §5.3)*. Severity **E / E / W**:
a missed bump is silent data corruption in someone's saved workflow, not a
style issue, so even loose mode keeps it visible.

The **state signature** is a hash over a canonical, sorted tuple built from the
model:

```
("in",  name, datatype) for each graph input
("out", name, datatype) for each graph output
("wdg", port_name, role, datatype) for each registered widget whose role
        persists — INPUT / OUTPUT / BIDIRECTIONAL / INTERNAL
("custom", ast_fingerprint(get_state), ast_fingerprint(restore_state))
        when either is overridden
```

Two precision points that keep false positives down. **`PortRole.DISPLAY`
bindings are excluded**: they are documented as "computed/read-only; not
persisted and not exposed as a graph port"
(`weave/widgetcore/port_models.py`), so they cannot change the state shape —
including them would flag every cosmetic UI edit. And the custom arm hashes
**`ast.dump` of the normalised body**, not the source text, so comments,
docstrings, whitespace and formatting changes do not trip it.

*The blind spot, stated plainly:* a custom `get_state` can put anything in the
dict, and no static analysis can diff its contents. So the custom arm is
deliberately **conservative** — any real code change inside `get_state` /
`restore_state` counts as a shape change and demands either a bump or an
explicit `# noqa: WV521`. It over-reports by design, on the ~1/5 of nodes that
override those methods; the other ~4/5 get an exact signature. Mark the rule
`heuristic=True` (the flag exists) so this is visible in `--list-rules`.

**WV522 — a class in the manifest has disappeared from the source**
*(warning; the "you just orphaned everyone's saved graphs" rule)*. If a node
class is in the manifest and no longer registered anywhere, every saved graph
containing it now loads as a MISSING ghost (§3.2). That may be intended — but
the fix, when it isn't, is `node_supersedes` on the replacement, and this is
the only moment anyone will think of it.

### 5.3 The manifest — where the second revision comes from

The engine already persists a file across runs: `write_baseline` /
`load_baseline` / `apply_baseline` (`weave_lint/engine.py:229-258`), keyed by
path+code+message, with `--baseline` / `--write-baseline` CLI flags
(`cli.py:253-256`). That is **precedent, not reuse** — a baseline suppresses
*findings*; it records no shape. WV521 needs a sibling artifact:

```jsonc
// weave_lint/node_state_manifest.json   — committed to the repo
{
  "SilkAgentNode": {
    "suite": "weave.plugins.silk",
    "state_api": 1,
    "signature": "sha256:9f2c…"
  }
}
```

- `--write-state-manifest` mirrors `--write-baseline`. The file is
  **committed**, and regenerating it is part of the change that bumps a
  version — the same discipline as a lockfile.
- Decision table: *signature differs + `state_api` bumped* → OK, entry
  rewritten. *Signature differs + `state_api` unchanged* → **WV521**.
  *Class absent from the manifest* → new node, recorded silently. *Class in
  the manifest but gone from source* → **WV522**.
- **The manifest pays for itself twice.** Beyond lint, it is a table of retired
  classes and the suites they came from, which turns the `GhostNode`'s message
  from "unknown class `FooNode`" into "`FooNode` was part of
  `weave.plugins.foo` and was removed — the graph kept its data" (§3.3, and
  open question 2 about recording the suite in the graph file).

*Dependency worth naming:* the linter has **no CI step today** —
`.github/workflows` does not exist and `[tool.weave_lint]` in `pyproject.toml`
is entirely commented out, so `python -m weave_lint node <paths>` is a manual
invocation. A manifest rule is only as good as its consistency, so WV521
effectively asks for the CI job that does not exist yet. Until it does, the
manifest still works — it just relies on developers running the linter, which
is what the committed-file discipline is for.

### 5.4 Where this lands in the phases

**All three rules belong in Phase 1, with the manifest**, not in Phase 4 as
the earlier draft of §4 suggested. The argument is short: Phase 1 introduces
`node_state_api`, and *a version field nobody enforces is worse than no
version field*, because it manufactures confidence — a loader that trusts
`state_api` to mean "the shape is unchanged" is more dangerous than one that
knows it has no information. The manifest is roughly a day of work
(`_signature()`, two CLI flags, one JSON read/write) against a rule set that
is otherwise trivial to add.

WV520 and WV522 are cheap enough to land first, in that order; WV521 arrives
with the manifest.

### 5.5 Widget payload changes — the second half of the signature

A widget's serialized value travels inside `widget_data` keyed by the node's
binding name, so the node signature sees a widget's *binding* (`name`, `role`,
`datatype`) but not the shape of the value the widget reads and writes. A
widget that changes its `CompositeValueWidget` payload from a 2-tuple to a
dict, with the node untouched, would be invisible to WV521 — a real hole,
because the node is the thing carrying the version number and the widget is
the thing that changed.

**Decided *(settles §7 q6)*: the widget contributes a signature of its own,
derived from its `MirrorContract`.** The payload shape is not spread across
the widget class — it is produced by `read_value` and consumed by
`write_value`, with `default_datatype` declaring what it is
(`panel/mirror_contracts.py:83-99`), and the widget linter already names that
exact subset: `MIRROR_VALUE_KEYS = {"read_value", "write_value",
"value_signal"}` (`weave_lint/widget/model.py:83`). So:

- The manifest (§5.3) gains a `widgets` section keyed by widget class name,
  holding `default_datatype` plus an `ast.dump` hash of the contract's
  `read_value` / `write_value` expressions — the same technique as the node
  signature, over three declarations rather than a whole class, so a refactor
  inside an unrelated method does not fire.
- The node signature records, per persisted binding, the **widget class bound
  to it**; the node domain's `ProjectIndex` already carries `widget_classes`
  (`weave_lint/node/model.py:154`), so the cross-domain link exists in shallow
  form and needs deepening, not inventing.
- A changed widget signature therefore surfaces as a WV521 finding **on every
  node that binds that widget** — which is where the `node_state_api` bump
  has to happen anyway.

Explicitly rejected: a `widget_state_api` classvar on the widget. A second
hand-maintained number is the thing §5 exists to avoid; a number nobody bumps
manufactures confidence exactly as an unenforced `node_state_api` would
(§5.4). The widget declares its contract, as it already does, and the linter
does the arithmetic.

Still not covered: a widget whose payload shape depends on runtime
configuration rather than its contract — the same class storing a tuple or a
dict depending on a constructor argument. That is a widget-design smell the
signature cannot see and the rule should not pretend to; it is now the *only*
residue of this gap rather than the whole of it.

---

## 6. Testing

Headless-first, because `HeadlessNode` runs the same `DataFlowCore` as canvas
nodes (`engine/headless.py`) — so §3.5's semantics are testable with no Qt and
no segfault surface (`QT_TEST_SEGFAULT_FINDINGS.md`).

1. `resolve_node` truth table — all five outcomes, including `migrate_state`
   raising, returning `None`, and returning a dict the class then fails to
   restore (which must land in DEGRADED, not crash the load).
2. Round-trip: ghost save→load→save byte stability; ghost rehydration after a
   suite loads.
3. Connection survival: every edge to a DEGRADED/MISSING node preserved; edges
   to a genuinely removed port dropped **and named** in the summary.
4. Registry: duplicate registration, unregister, generation bumps, listener
   fan-out.
5. Reload under load: swap while a *different* node computes; refusal while the
   target computes; undo of a whole reload.
6. Failure isolation: a suite with one broken module never partially registers.
7. Lint (§5): the state signature is stable across a comment-only edit and a
   reformat, and changes on a port rename, a datatype change, a new persisted
   widget binding, and a real edit inside a custom `get_state`; a DISPLAY-role
   binding never affects it.
8. Handoff fidelity (§3.11): write→read preserves unsaved edits, the dirty
   flag, the original path and the layout — reusing the *same* fixture that
   proves save→load losslessness, because relaunch is that path with a
   process boundary in the middle.
9. Handshake failure: a child that exits non-zero leaves the parent alive,
   reports the reason, and deletes no handoff — asserted by a stub child that
   fails on purpose, so the test needs no second GUI.
10. Loop guard: three synthetic fast relaunches produce a clean start with the
    offending suite quarantined **and named** in the report.
11. Programmatic surface (§3.10): `reload_suite` on a suite with a syntax
    error returns a report containing the traceback and changes nothing
    observable — registry generation, tree contents and live instances all
    identical before and after; a wrong-thread call raises rather than
    mutating the scene.

12. Snapshot round trip (§3.12): the payload survives write→read with unsaved
    edits, dirty flag, origin path and layout intact — the *same* fixture as
    test 8, because the handoff and the autosave file are one artefact.
13. Dirty flag (§3.12): clean after open; dirty after one edit; **clean again
    after undoing back to the save mark**; clean after save — the property a
    hand-maintained boolean gets wrong.
14. Crash detection (§3.12): a snapshot left behind by a dead pid is offered;
    one owned by a live pid is skipped; a clean shutdown leaves none.
15. Recovery is non-destructive (§3.12): recovering, then discarding, leaves
    the user's file byte-identical throughout — asserted on disk, not in the UI.
16. Explicit user-suite loading (§3.6): a suite in the user plugin directory
    loads and registers its nodes, while a module of the same name in that
    directory is **not** importable by a bare `import` — the assertion that
    `sys.path` stayed clean.
17. Widget signature (§5.5): changing `default_datatype`, `read_value` or
    `write_value` on a `MirrorContract` produces a finding on every node that
    binds that widget; a comment-only edit elsewhere in the widget produces
    none.
18. Startup order (`weave/bootstrap.py`): a relaunched start restores its
    handoff without a prompt; the autosave that follows writes the
    *restored* graph and not the empty one it replaced; a quarantined
    suite is skipped; `report_ready` lands only once the session is up;
    a queued relaunch request reaches the confirmation. Each is an
    ordering whose omission is silent, which is why they are asserted
    rather than documented.
19. Viewport (§3.12): zoom and centre survive save→load and the
    snapshot; a file with no `view` section, or an unusable one, loads
    with the graph intact — the viewport must never cost more than it
    is worth.
20. Shutdown ordering: the pool releases before the session snapshot
    (reverse registration order, on the two real owners); a pool that
    had to be terminated reports an unclean release and is still
    reachable when the forceful tier runs.
21. Deferred callbacks outlive their scene: each of `UndoManager`'s
    six `singleShot` callbacks, fired after the canvas's C++ half is
    destroyed, returns rather than raising. An exception there while
    the collector happens to be running is fatal, not catchable — see
    `docs/QT_TEST_SEGFAULT_FINDINGS.md`.
22. The other two owners: every shared-memory segment is unlinked by
    the one participant, and a segment that refuses to unlink is
    reported without stopping the next one; a released ledger refuses
    the next write with `LedgerClosed`, and `release` waits out a write
    in flight, reports that it did not go quiet, and lets it finish
    uninterrupted. The suite also gives each test its own registry:
    running one is terminal by design — later registrations release
    immediately, so a resource built during teardown is still let go
    of — which is right for a process on its way out and wrong for a
    test session, where the relaunch test otherwise left every later
    test's owners releasing themselves on registration.
23. The refusal an agent gets (§7 q13): a relaunch's `LedgerClosed` is
    `retryable` and a quit's is not; a write tool called against a
    closed ledger *returns* `ok=False, retryable=true` rather than
    raising; `registry.busy()` names what a release would interrupt,
    survives a probe that raises, and goes empty once released; and a
    relaunch refuses — spawning nothing, releasing nothing — while a
    probe says a write is in flight.

---

## 7. Open questions

1. **`node_version` on every existing node, or defaults only?** *Settled by
   §5.2:* defaults on `BaseControlNode` (zero-touch for all 100 node classes),
   with WV520 requiring an **explicit** `node_state_api` only on the 16 classes
   that override `get_state` / `restore_state` — the ones whose shape the
   framework cannot derive. Kept here because it is the question §5 answers.
2. **Does the graph file record the *suite* a class came from?** *Settled by
   §3.3:* yes — `"suite"` alongside `"class"` in Phase 1, derived from
   `cls.__module__`, name-first resolution with the suite as disambiguator and
   diagnostic. Forced by the registry being keyed on the bare class name, which
   makes cross-suite collision expected once user and machine-authored suites
   exist.
3. **Per-node `migrate_state` vs. a suite-level migration module.** Per-node is
   proposed (§3.1); a suite-level table would centralise cross-node renames.
   Both can coexist — decide when the first real migration is written.
4. **Should DEGRADED default to PASSTHROUGH at all?** The type-castability
   heuristic (§3.2) is a guess about intent. The conservative alternative is
   "always DISABLED, user promotes to passthrough". Decide with one real
   example in hand.
5. **User plugin directory** — `~/.weave/plugins` as a `sys.path` entry, or
   explicit loading? *Settled by §3.6:* explicit, via
   `spec_from_file_location` under a `weave_user_plugins.<name>` prefix. A path
   entry would make a user-writable directory ambiently importable and
   shadowing-capable, and §3.10's validator needs single-suite loading anyway.
   What remains for `PLUGIN_STRUCTURE_PLAN.md` is only *discovery* policy —
   which directories are scanned and whether a suite auto-loads — not the
   import mechanism.
6. **Widget versioning** — *Settled by §5.5:* a manifest `widgets` section
   fingerprinting each `MirrorContract`'s `read_value` / `write_value` /
   `default_datatype`, linked from the node signature so the finding lands on
   the nodes that bind the widget. `widget_state_api` rejected. Residue: a
   widget whose payload shape varies with constructor arguments.
7. **Is the relaunch handoff the same artefact as crash recovery / autosave?**
   *Settled by §3.12:* one artefact, one writer, three triggers — and all
   three are now in scope, autosave and crash recovery in Phase 5 and relaunch
   in Phase 6. Neither of the first two existed in any form, so nothing is
   being retrofitted; the shape is simply chosen once.
8. **A supervisor process instead of spawn-and-handshake?** A thin launcher
   that owns restart makes relaunch trivially reliable — no handshake, no
   orphan window, and a crash loop is handled by the thing that is still
   running. It also changes how Weave is started, packaged and attached to by
   a debugger, which is why §3.11 does not propose it. Revisit if relaunch
   becomes routine rather than occasional.
9. **Model-server handover across a relaunch** (§3.11). Adopting the running
   GGUF server saves the weight reload but risks an orphan holding VRAM when
   the relaunch fails. Decide with a measurement: if a cold model load is
   under a few seconds for the models actually used, the question is moot.
   *Narrowed 2026-09-02:* the server is now a `ShutdownRegistry`
   participant, so the orphan half of the risk is handled — a relaunch
   releases it before it spawns, and a quit releases it whether or not a
   node was deleted first. What remains is purely the trade the
   measurement settles: is the weight reload worth an adoption protocol
   at all?
10. **Autosave cadence and retention** (§3.12). Idle-debounced with an
    elapsed ceiling is proposed; the numbers (2 s / 30 s, and how many previous
    snapshots to keep) are guesses until someone runs a large graph and
    measures what `GraphSerializer.serialize` costs on the main thread. If it
    is expensive enough to be felt, the answer is not a longer timer but
    serialising off-thread from an already-built dict. The measurement is
    still owed; the viewport section added on 2026-09-02 is two numbers
    and a point, so it does not change the answer.
11. ~~**Which owners still teardown themselves?**~~ **Answered
    2026-09-02.** Four are on the `ShutdownRegistry` and the list is
    written down (`SESSION_PERSISTENCE.md`, "The shutdown registry"):
    the pool, the model server, the shared-memory segments and the task
    ledger. The segments moved off one `atexit` unlink per segment,
    which leaked a callback and a live handle per buffer and never ran
    before a relaunch. The ledger turned out not to be an unlink at all
    but a *writer right* — `release` closes a process-wide gate and
    waits out the write in flight so a relaunch cannot spawn a second
    writer over a live transaction; a later write raises
    `LedgerClosed`. What is still off the registry is deliberate:
    plugin quiesce has its own protocol (§3.6) and autosave is a timer
    the session owns.
13. ~~**What should a tool call in flight when the ledger closes tell
    the agent?**~~ **Answered 2026-09-02**, in three parts. *The
    refusal carries the difference:* `ShutdownRegistry.run` takes a
    `reason`, recorded before anything is released, and a relaunch's
    `LedgerClosed` is `retryable` where a quit's is not — "the same
    call will work once the replacement is up". *The tools reply
    instead of raising:* `PlanResult` gained `retryable`, and every
    write tool returns `ok=False` with it, the shape a conflict already
    had. An agent has nowhere to put a traceback. *And the sequence
    asks first:* a participant may register a `busy()` probe, and
    step 2 refuses a relaunch while one says something is in flight —
    §3.8's rule, widened past nodes — so the only calls that meet a
    closed ledger are those arriving *during* the restart, which is
    exactly the case `retryable` describes. Shutdown itself never
    consults `busy()`: a process on its way out does not get to wait,
    which is what `timeout_s` is for. `reopen` now has its non-test
    caller via `os.register_at_fork`, which also replaces the lock — in
    the child it would be held by a thread that does not exist.
14. **Which other owners owe a `busy()` probe?** Only the ledger
    answers one today. A node computing is covered by §3.8's quiesce,
    but a task submitted to the pool programmatically — no node, no
    interaction — is not, and neither is a model server mid-generation;
    both would be interrupted by a relaunch that could have asked. The
    probe is cheap to add and the honest reason it is not there yet is
    that nobody has been bitten. Related: a refusal makes the human
    click Restart again, where a short bounded wait-then-retry might be
    the kinder shape — decide when there is a second probe to weigh it
    against. *Raised 2026-09-02.*
15. **Is `retryable` a property of the plan tools or of every
    agent-facing call?** The ledger's refusal now says whether asking
    again will help, because the ledger is the thing a relaunch closes.
    A file write, a subagent or an MCP call in flight across the same
    restart has no comparable vocabulary — it either completes, or
    fails in whatever words its own layer uses. Whether "not done, ask
    again shortly" belongs in a shared result shape, or stays a
    property of the one surface that can currently promise it, is
    unsettled. *Raised 2026-09-02.*
16. **Should closing a modified session block on a prompt at all, given
    autosave?** Once a crash costs nothing, "Save / Discard / Cancel" on close
    is arguably ceremony inherited from applications without a snapshot. The
    conservative answer — and the one Phase 5 implements — is to ask, because
    the snapshot is recovery, not a save, and the user's file is still the
    only durable artefact they own.

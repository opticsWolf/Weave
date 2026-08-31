# Weave Hot Load / Hot Reload & Node Versioning Plan

**Written:** 2026-08-31 (audit of `dev` @ `7f96289`)
**Status:** PLANNED — no implementation has started; this document is the basis.
**Prerequisite reading:** `PLUGIN_STRUCTURE_PLAN.md` (load-policy axis, suite
layout), `WRITING_A_PLUGIN.md`, `REFACTOR_HANDOVER.md`.

Every claim below cites the file it was verified at. Re-verify citations before
working an item — the code moves.

---

## 0. Goal & non-goals

Three user stories, which turn out to be **one mechanism** (§2):

1. *"I just wrote a new node / widget / plugin. Show it in this running session
   without restarting."* — **hot load**.
2. *"I just changed a node I'm using. Pick up the change without losing my
   graph."* — **hot reload**.
3. *"I'm opening a workflow from three months ago. Some nodes have changed or
   disappeared. Tell me exactly what happened, don't silently mangle it."* —
   **versioning / compatibility**.

**Non-goals of this plan.** Reloading Weave *core* (`engine/`, `node/base`,
`canvas/`, `widgetcore/`) — the reload boundary is a plugin/library **suite**,
never the framework. Live-patching a node *while its `compute()` runs*.
Cross-process reload. Hot-swapping port **types** already in use by live traces
(§3.9). Rolling a node *back* to an older class version (files record what they
need; the app ships one version of each class).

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

---

## 4. Phases

**Phase 0 — registry hygiene.** `unregister` / `replace`, the tree
duplicate-append fix, `generation`, change listeners; menus subscribe.
*No user-visible behaviour change.* Acceptance: registering a same-named class
twice leaves exactly one tree entry; menu rebuilds on notification.

**Phase 1 — versioning & lossless load** *(ships alone; highest value)*.
`node_version` / `node_state_api` / `node_supersedes` / `migrate_state`;
`resolve_node`; serializer writes and reads the two new keys; `GhostNode`;
the five-outcome ladder; the load summary; protected re-save.
Acceptance: a graph referencing an unknown class round-trips save→load→save
byte-identically in its unknown parts, with every connection intact — the
current failure (§1.4) reproduced first as a regression test.

**Phase 2 — hot load.** `NodeRegistry.load_suite(name)` performing the dry-run
import and commit; a Plugin Manager panel listing discovered-but-unloaded
suites (scan `weave/plugins/*` plus a user plugin dir, e.g.
`~/.weave/plugins`); ghost rehydration pass after a successful load.
Acceptance: drop a new plugin folder in, click Load, place its node, and
rehydrate a ghost from a previously-degraded file — no restart.

**Phase 3 — hot reload.** Suite reload (§3.6) + the live-instance swap (§3.5)
as one compound command; quiesce and refusal rules; mirror rebuild.
Acceptance: edit a node's `compute()` and its widget layout, reload, and every
existing instance on the canvas keeps its position, widget values and
connections while running the new code; Ctrl+Z restores the previous session
state.

**Phase 4 — developer ergonomics.** Opt-in file watcher (debounced, suite-
scoped) driving Phase 3; reload button per suite in the Plugin Manager;
`node_version` bump reminder in `weave_lint` when a node's `get_state` shape
changes; docs in `WRITING_A_PLUGIN.md`.

---

## 5. Testing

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

---

## 6. Open questions

1. **`node_version` on every existing node, or defaults only?** Defaults (`1`)
   make the change zero-touch, but then the first real bump is invisible in
   diffs. Recommendation: defaults now; `weave_lint` rule from Phase 4.
2. **Does the graph file record the *suite* a class came from?** It would let a
   ghost say "install `weave.plugins.foo`" instead of "class unknown", and let
   Phase 2 offer the install. Cheap to add now, impossible to backfill later —
   recommendation: add `"suite"` alongside `"class"` in Phase 1.
3. **Per-node `migrate_state` vs. a suite-level migration module.** Per-node is
   proposed (§3.1); a suite-level table would centralise cross-node renames.
   Both can coexist — decide when the first real migration is written.
4. **Should DEGRADED default to PASSTHROUGH at all?** The type-castability
   heuristic (§3.2) is a guess about intent. The conservative alternative is
   "always DISABLED, user promotes to passthrough". Decide with one real
   example in hand.
5. **User plugin directory** — `~/.weave/plugins` as a `sys.path` entry, or an
   explicit registration file? Interacts with `PLUGIN_STRUCTURE_PLAN.md`'s
   load-policy axis and should be settled there.

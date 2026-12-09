# Plugin / Library Structure Plan

Status: **proposed** (mechanism + linter landed; file moves await approval).

Goal: replace the five diffracted top-level buckets
(`default_nodes`, `custom_nodes`, `default_widgets`, `custom_widgets`,
`plugins`) with a structure organised by the one axis that carries a real
mechanism — **load policy** — and give every feature/suite a consistent
internal layout so a large plugin never degrades into one flat folder.

---

## 1. Why the current layout is diffracted

The five folders encode **two orthogonal axes** as flat siblings, and the
axes leak into each other:

|            | node (behavior) | widget (UI)       |
| ---------- | --------------- | ----------------- |
| always-on  | `default_nodes` | `default_widgets` |
| opt-in     | `plugins/*`     | *(none)*          |
| user       | `custom_nodes`  | `custom_widgets`  |

Concrete problems:

- **Features are split across trees.** The numpy suite is
  `plugins/numpy_nodes` (nodes) **plus** `default_widgets/numpy_table`
  (its widget). The llm suite is `plugins/llm` **plus**
  `default_widgets/llm_stream_viewer`. One feature, two homes.
- **The widget axis has no mechanism.** Only *node* packages run
  `import_submodules`; widget packages are plain import namespaces. So
  `default_widgets` vs `custom_widgets` is naming-only — zero behavioral
  difference.
- **`custom_nodes` is an empty vestige** (just a discovery hook, no
  modules). `custom_widgets/proxy_widgets` is framework infrastructure
  mislabeled "custom".
- **"custom" is not a real axis** — user code is simply *a plugin the
  framework does not ship*.

---

## 2. Target layout

Three buckets, split by **role**, not provenance:

```
weave/
  widgets/            # shared UI toolkit — building blocks used by many nodes
                      #   separator_line, sync_button, composite_value,
                      #   path_picker, code_syntax/, markdown_*, proxy_widgets/
  library/            # always-on built-in features (auto-registered)
    paths.py          #   small feature: a flat module
    imaging/          #   large feature: role-structured (see §3)
      nodes/  widgets/  functions/
  plugins/            # opt-in suites; nothing imported automatically
    numpy/            #   self-contained: nodes/ + widgets/ + functions/
    llm/              #   self-contained: nodes/ + widgets/ + functions/
```

- **`widgets/`** — the widget "stdlib": any widget imported by 2+ node
  modules. This is the only place widgets need to be shared.
- **`library/`** — always-on nodes; auto-registered via a single
  `import_node_tree(__name__)` scan.
- **`plugins/<suite>/`** — opt-in; each suite owns *both* its nodes and
  its private widgets/functions, so numpy/llm stop being scattered.

Dropped: `custom_nodes`, `custom_widgets`. **User extension = author a
package and import it** (or register an entry point), exactly like a
plugin — not a magic in-tree folder. `default_nodes` → `library` (the
"default" qualifier is redundant once `custom` is gone).

---

## 3. The role convention (inside a feature/suite)

A feature large enough to warrant structure splits into up to three role
subpackages. **Only `nodes/` is discovery-scanned:**

| folder       | discovered? | contents                                            |
| ------------ | ----------- | --------------------------------------------------- |
| `nodes/`     | **yes**     | `@register_node` classes (thin graph/Qt wiring)     |
| `widgets/`   | no          | the feature's private UI; imported by its nodes     |
| `functions/` | no          | Qt-free compute/algorithm logic; headless-testable  |

Why only `nodes/` needs discovery: discovery exists solely to fire
`@register_node` side effects. Widgets and functions arrive **transitively**
— the node module that uses them imports them — so unused UI never loads,
and there is nothing to "discover".

A node stays thin; the real work lives in `functions/` (unit-testable
without a `QApplication`, matching the Qt-free engine split) and the UI in
`widgets/`.

**Small features stay flat** — `library/paths.py` is fine. Don't impose
three folders on a two-file node; that is as messy as under-structuring a
big one. Rule of thumb: reach for `nodes/ widgets/ functions/` once a
feature exceeds ~3 modules or has a non-trivial private widget.

---

## 4. Discovery contract (implemented)

`weave/_discovery.py` now provides two scanners:

- **`import_submodules(pkg)`** — unchanged. Imports direct submodules,
  skips subpackages. Used by a single opt-in suite whose modules are flat.
- **`import_node_tree(pkg)`** — new, recursive. Imports a module iff it is
  either a **direct submodule** of `pkg` (flat small features) **or** under
  a **`nodes/` subpackage** at any depth. `widgets/`, `functions/`, and
  feature-root helper modules are skipped. Failures are collected and
  reported loudly, same as before.

Two wiring idioms:

```python
# library/__init__.py  — one central scan reaches every library/<feature>/nodes/*
from weave._discovery import import_node_tree
IMPORT_FAILURES = import_node_tree(__name__)

# plugins/llm/__init__.py  — opt-in; importing the suite registers its nodes
from weave._discovery import import_node_tree
IMPORT_FAILURES = import_node_tree(__name__)
```

Under a tree scan, a feature's `nodes/__init__.py` stays **empty** — the
central scan does the work. (Because `importlib` caches, a self-discovering
`__init__` would not double-register, but empty is the intended shape.)

---

## 5. Move-map (current → target)

Placement rule for widgets: **imported by 2+ node modules → `weave/widgets/`
(shared toolkit); single-consumer → next to its feature.** First-pass
classification below; the exact per-file map is produced and reviewed at
execution time (§7).

### Shared widget toolkit → `weave/widgets/`  (P1 — verified by importer count)
Widgets imported by **2+ features** (evidence in parentheses):
- `default_widgets/separator_line.py`  (5 library + ~20 numpy nodes)
- `default_widgets/sync_button.py`     (5 library + 2 llm + path_picker)
- `default_widgets/composite_value.py` (file_tree + 5 widgets; base class)
- `default_widgets/path_picker.py`     (4 library + gguf_loader)
- `default_widgets/markdown_converter.py` (markdown node + widget + chat_display)
- `default_widgets/markdown_widget.py`    (markdown node + 2 llm nodes)

Closed under its own deps: `path_picker → composite_value + sync_button`
and `markdown_widget → composite_value + markdown_converter` are the only
intra-set edges, all inside the set.

**Correction to an earlier guess:** `code_widget.py` and `code_syntax/`
have a *single* consumer (the `code` node) — they are **not** shared; they
move with the code feature in P2. Likewise `sync_tool_button.py`
(sync-tool-button test node) and `file_permission_list.py`
(file-permission node) stay single-feature.

### Zero-consumer modules → repo-root `zero_consumers/` (outside `weave`)
Not imported anywhere in the shipped tree; parked as backup (likely
not-yet-wired code), unreachable by import or discovery, for later review:
- `default_widgets/file_search_engine.py`   (`FileSearchEngine`, 0 refs)
- `default_widgets/llm_stream_viewer.py`     (`LLMCodeMarkdownViewer`, 0 refs)
- `custom_widgets/markdown_code_widget.py`   (0 refs)
- `custom_widgets/example_custom_widget.py`  (example, 0 refs)
- `custom_widgets/proxy_widgets/`            (framework infra, 0 refs today)

### `default_nodes/` → `weave/library/`
- Flat small nodes stay flat: `basic.py`, `paths.py`, `code.py`,
  `python_math.py`, `type_adapter.py`, … → `library/*.py`
- The `numpy` subfolder currently under `default_nodes/` and the numpy
  plugin merge (see below).

### numpy suite → `weave/plugins/numpy/`
- `plugins/numpy_nodes/*.py` → `plugins/numpy/nodes/*.py`
- `default_widgets/numpy_table.py` → `plugins/numpy/widgets/numpy_table.py`
  (single consumer)
- pure array/stat helpers extracted from nodes → `plugins/numpy/functions/`

### llm suite → `weave/plugins/llm/`
- `plugins/llm/gguf_loader.py`, `gguf_chat.py`, `chat_display.py`
  → `plugins/llm/nodes/*`
- `default_widgets/llm_stream_viewer.py` → `plugins/llm/widgets/`
  (single consumer)
- inference/session logic → `plugins/llm/functions/`

### Single-feature widgets → beside their feature
- `default_widgets/file_permission_list.py` → with the file-permission node
- `default_widgets/file_search_engine.py` → with the file-search node

### Deleted
- `custom_nodes/` (empty vestige)
- `custom_widgets/` (after `proxy_widgets` + `markdown_code_widget` and
  `example_custom_widget` relocate; the latter becomes a documented
  *external* example, not an in-tree folder)

---

## 6. Restructuring guide (per feature)

Checklist to convert one feature to the convention:

1. **Create** `plugins/<suite>/` (or `library/<feature>/`) with
   `nodes/`, and `widgets/` / `functions/` only if needed.
2. **Move node modules** into `nodes/`. Leave `nodes/__init__.py` empty
   (central scan) or `import_submodules(__name__)` for a standalone
   opt-in suite.
3. **Move the feature's private widgets** into `widgets/`; move shared
   ones to `weave/widgets/`.
4. **Extract Qt-free logic** from each node into `functions/` where it
   earns a headless test. (Optional but encouraged for large nodes.)
5. **Rewrite imports**: `weave.default_widgets.X` →
   `weave.widgets.X` (shared) or `..widgets.X` (private);
   `weave.plugins.numpy_nodes.X` → `weave.plugins.numpy.nodes.X`, etc.
   No compatibility shims — old paths must fail loudly (project rule).
6. **Wire the package `__init__`** per §4.
7. **Verify**: `tests/test_imports.py` (every module imports),
   `tests/test_discovery.py` (scanner scope), the node registry count is
   unchanged, and `weave_lint node` is clean (WV902 below).

Do features **one per commit**, keeping the suite green at each step.

---

## 7. Linter rule WV902 (implemented)

`WV902 — node registered outside a nodes/ package` (domain: node, section
ARCH; strict=error, relaxed=warn, loose=info).

Fires when a `@register_node` class lives under a `widgets/` or
`functions/` package. Those folders are never scanned by discovery, so a
node placed there **registers nowhere and silently disappears from the
palette** — WV902 turns that silent footgun into a loud error. It keys off
the *new* convention directory names, so today's tree (which has no such
folders) stays green; the rule activates automatically as suites adopt the
convention. `tests/test_weave_lint.py` covers positive/negative cases and
asserts the shipped tree is clean.

Possible future companions (not yet built): flag a `@register_node`
orphaned in a suite root that has a sibling `nodes/` (also non-discovered);
flag a `QWidget` subclass defined under `nodes/` (tidiness, not
correctness).

---

## 8. Execution phases

- **P0 — mechanism + guardrail (DONE).** `import_node_tree` in
  `_discovery.py`; WV902 in `weave_lint`; tests; this document. No file
  moves; behavior unchanged; all suites + ruff + mypy green.
- **P1 — shared widget toolkit (DONE).** Created `weave/widgets/`, moved the
  six shared widgets, rewrote ~50 importers. Zero-consumer modules parked in
  `zero_consumers/`.
- **P2 — library (DONE).** `default_nodes` → `library` with
  `import_node_tree`; deleted `custom_nodes`. Folded the single-feature
  widgets into co-located feature packages — `library/code/`,
  `library/file_permission/`, `library/sync_tool_button/` (each `nodes/` +
  `widgets/`) — the first real users of the recursive scanner. 79 nodes still
  register. `default_widgets/` now holds only `numpy_table` (→ P3).
- **P3 — plugins (DONE).** Folded both suites into self-contained packages:
  `plugins/numpy/{nodes,widgets}` (numpy_nodes/* → nodes/*, numpy_table →
  widgets/) and `plugins/llm/nodes` (llm has no private widget — all its UI
  is shared toolkit). Both wire `import_node_tree`. `default_widgets/` fully
  retired. `functions/` layer deferred (optional; no pure logic split out
  yet). 79 nodes still register.
- **P4 — retire `custom_widgets`; document external extension (DONE).**
  Deleted the last vestigial folder (`custom_nodes` went in P2). Added
  `WRITING_A_PLUGIN.md` (the suite layout, discovery wiring, WV902 guardrail,
  and "user extension = author a package and import it"). Refreshed the
  `docs/archive/REFACTOR_HANDOVER.md` module map + discovery notes to the new layout.

**All phases complete.** The five diffracted buckets (`default_nodes`,
`custom_nodes`, `default_widgets`, `custom_widgets`, `plugins/numpy_nodes`) are
gone; every node lives in `library/` or `plugins/<suite>/`, every widget in the
shared `weave/widgets/` toolkit or a feature/suite-private `widgets/`.

Each phase is mechanical (moves + import rewrites + `__init__` wiring),
verified by the import smoke test, the discovery test, the registry count,
and `weave_lint`.

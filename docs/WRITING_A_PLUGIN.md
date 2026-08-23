# Writing a Weave plugin

A **plugin** is just a Python package whose import registers nodes. There is
no plugin base class or manifest to implement — importing a module runs its
`@register_node` decorators, which populate the global `NODE_REGISTRY`. This
guide covers how to lay a suite out so it scales cleanly. See
`PLUGIN_STRUCTURE_PLAN.md` for the rationale behind this structure.

## Layout

A suite is a package with up to three **role** subfolders:

```
my_suite/
  __init__.py        # registers the suite (see "Wiring" below)
  nodes/             # @register_node classes — DISCOVERED
    __init__.py      # empty
    thing.py
  widgets/           # this suite's private UI — NOT discovered
    __init__.py
    thing_view.py
  functions/         # Qt-free compute/algorithm logic — NOT discovered
    __init__.py
    solver.py
```

Rules of thumb:

- **Only `nodes/` is auto-imported.** Discovery exists purely to fire
  `@register_node` side effects, which only node modules have.
- **Widgets and functions load transitively** — the node module that needs
  them imports them directly (`from ..widgets.thing_view import ThingView`).
  Unused UI never loads.
- **Keep nodes thin.** A node is graph/Qt wiring; put the real algorithm in
  `functions/` (it's then unit-testable without a `QApplication`, matching
  the Qt-free engine).
- **Small suites stay flat.** A one- or two-module suite can skip the
  subfolders and just be `my_suite/thing.py` — flat top-level modules are
  discovered too. Reach for `nodes/ widgets/ functions/` once a suite grows
  past ~3 modules or gains a non-trivial private widget.
- **Shared widgets** (used by more than one suite) belong in the framework
  toolkit `weave/widgets/`, not in a suite's private `widgets/`.

## Wiring

Point the suite's `__init__.py` at the recursive scanner:

```python
# my_suite/__init__.py
from weave._discovery import import_node_tree

IMPORT_FAILURES = import_node_tree(__name__)
__all__: list = []
```

`import_node_tree` imports every flat top-level module **and** every module
under a nested `nodes/` package, skipping `widgets/` and `functions/`. Leave
`nodes/__init__.py` empty — the central scan does the work. Per-module import
failures are logged, warned, and collected in `IMPORT_FAILURES` (a broken node
file never silently vanishes).

Built-in nodes (`weave/library/`) and the bundled suites (`weave/plugins/numpy`,
`weave/plugins/silk`) all follow exactly this pattern.

## Registering your suite

Nothing is imported automatically except `weave.library`. An application opts
in to a suite by importing it once at startup:

```python
import weave.library            # always-on built-ins
import my_package.my_suite      # your nodes register on import
```

That is the entire "user extension" story — there is no in-tree `custom_nodes`
or `custom_widgets` folder anymore. Author a normal package anywhere on
`sys.path` and import it.

## Guardrail (WV902)

The linter enforces the one correctness footgun: a `@register_node` class under
a `widgets/` or `functions/` folder is **never discovered** and would silently
fail to register. `weave_lint node` flags this as **WV902**. Keep nodes under
`nodes/` (or flat at the suite root) and you'll never hit it.

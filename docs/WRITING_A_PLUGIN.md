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

## A set's manifest and its id

A suite that ships as a **plugin set** has a `weave-plugin.toml` at its root, which the plugin host reads (`weave.plugin.PluginHost`, manifest P2). From `weave-plugin 1.1` (stable since 2026-10-25) the set names its publisher:

```toml
format = "weave-plugin 1.1"

[plugin]
publisher = "acme"          # who publishes it
id = "tools"                # the short id: menus and the palette show it
version = "0.1.0"
weave = ">=0.1, <0.2"
requires = ["weave/numpy >=0.1", "veil"]   # full ids, or short ones
```

- **The full id is `publisher/id`** (`acme/tools`). The host keys loaded sets, grants and kind ownership by it, and `plugins.list` reports it with `short_id` and `publisher`. A kind's qualified name carries it: `acme/tools:AcmeGain`.
- **Short ids may repeat** across publishers: `acme/tools` and `beta/tools` load side by side. Two sets with one full id are both refused (`WL308`).
- **A short id resolves** where one is expected: in `requires`, in `plugins.unload` and `plugins.reload`, in `PluginHost.unload`. It goes to `weave/<id>` when that is loaded, else to the only set with that short id. If several sets match, it is refused (`WL325`) and you give the full id.
- **Kind names stay unique** across every set, whatever the publisher (`WL316`). Saved graphs keep bare kind names, so they reopen unchanged.
- **`weave` is reserved** for sets shipped with Weave. Until sets are signed, a set may name it only from a first-party root: Weave's own `weave/plugins`, or a folder in `$WEAVE_FIRST_PARTY_ROOTS` (`PluginHost(first_party=...)`). Elsewhere it is refused (`WL323`).
- **A 1.0 manifest** names no publisher and loads as `local/<id>` (info `WL324`). Capability grants recorded under the short id before publishers existed move to the full id of a `local` or `weave` set.

## Node icons

A set can ship its own icons. Put them in an `icons/` folder next to
`weave-plugin.toml`; the manifest does not mention them:

```
tools/
  weave-plugin.toml
  icons/
    gain.svg
    tools-mixer.svg
```

A node names one by the file name without `.svg`, in `meta.icon`,
`class_icon` or `subclass_icon` (in Python, `node_icon = "gain"`). Weave draws
it wherever it draws a built-in icon: the header, the add-node menu, the dock
and groups. This needs **Weave 0.3.1** or newer and the `weave-gpui` app; an
older Weave ignores the folder.

- Your plugin's icon wins over a built-in icon of the same name, for your own
  nodes only. Another plugin's `gain.svg` is a different icon. (Weave's own
  plugins are the exception: their icons are built into Weave, and those come
  first.)
- **Names** may hold `a-z`, `0-9` and `-`.
- **Format:** an SVG with `viewBox="0 0 24 24"` and
  `xmlns="http://www.w3.org/2000/svg"`, drawn in `currentColor` so it takes the
  theme's colour. Tabler's outline style with `stroke-width="1.5"` matches the
  built-in icons; Weave thickens the root's stroke for a bold title.
- **Allowed:** `svg` (the root), `g`, `path`, `circle`, `ellipse`, `line`,
  `polyline`, `polygon` and `rect`, with their geometry and `transform`,
  `fill`, `stroke`, `stroke-width`, `stroke-linecap`, `stroke-linejoin` and
  `class`; the root also `width` and `height`. `fill` and `stroke` are `none`
  or `currentColor`.
- **Refused:** everything else, such as `script`, `style`, `image`, `use`,
  `foreignObject`, `text`, animation, `id`, event attributes, any `href` or
  `url()`, a DOCTYPE or entities, and elements nested more than 16 deep.
- **Limits:** 16 KB a file and 256 files a plugin. Links that lead out of the
  plugin's folder are not followed.

A file that breaks a rule is left out with a `WL331` warning that names it and
says why; the plugin still loads. `weave-dev check <folder>` reports the same.
`plugins.reload` and loading the plugin again read the folder afresh.

## Demo nodes in Browse Nodes and search

Nodes whose class (`meta.class` / `node_class`) is `"Demo"` are left out of
**Browse Nodes** and the canvas menu so everyday palettes stay tidy. Node
search still finds them, with their `Demo` category shown beside the name.
Agents calling `graph.kinds` still receive them, marked with `"demo": true` on
compact index rows.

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

## Loading without a restart

The "import it at startup" story above is still the one an *application*
uses. A person using Weave has a second one: drop the suite folder into
the user plugin directory and load it from **Plugins** in the canvas
menu.

```
~/.weave/plugins/            # or $WEAVE_USER_PLUGIN_DIR
  my_suite/
    __init__.py
    nodes/
      __init__.py
      thing.py
```

The Plugin Manager lists what it finds there, and next to the suites
shipped with Weave, without importing any of it — discovery reads the
filesystem, and a directory you can write to is only executed when you
click **Load**. Loading is all-or-nothing: the suite is imported into a
throwaway registry and every declared class constructed once, and only
then do the classes reach the session. A syntax error in one module
leaves the session exactly as it was, and says so.

User suites are **not** put on `sys.path`. Each is imported by file
location under the reserved `weave_user_plugins.<name>` prefix, so a
module in your suite cannot shadow a stdlib or `weave` name by accident,
and nothing else in the process gains the ability to import from that
directory.

If the graph you have open was saved with nodes from a suite that was
not loaded, those nodes are on the canvas as placeholders holding their
data and their wires. Loading the suite rebuilds them in place.

## Reloading while you work

**Reload** re-imports a loaded suite and swaps every node of it that is
already on the canvas onto the new code — same position, same widget
values, same connections — as one undo step. Ctrl+Z puts the previous
session back. Tick **Reload on save** and every save of one of the
suite's files does it for you (debounced, so one save is one reload).

Things worth knowing before you rely on it:

- **The unit is the suite, never one file.** Your `nodes/` import your
  `functions/` and `widgets/`, and reloading one of the three would
  leave mixed generations behind. The whole suite's modules are dropped
  from `sys.modules` and imported afresh, which is also what makes a
  **new** file appear.
- **A failed import changes nothing.** The outgoing modules are held
  aside and put straight back, so a typo means the session keeps running
  the code it was running.
- **Ports follow the class.** A port you added shows up on existing
  nodes; a port you deleted goes, and any wire into it is dropped and
  named in the summary. A port a *user* added by hand on a node instance
  is left alone.
- **Reload is refused, not forced, when it would be unsafe** — while a
  node of that suite is still computing (it is asked to cancel first),
  and while a drag or a connection gesture is in flight. You get a
  reason, not a broken canvas.
- **Module-level state is reborn empty.** A cache or singleton at the
  top of one of your modules starts over on every reload. That is
  correct, and it is worth designing for.
- **Shared types must not live in a reloaded module.** A reloaded
  `Enum` or dataclass is a *new* type with the same name, so an
  `isinstance` check elsewhere in the process fails against it. Weave's
  own cross-suite contracts are `Protocol`/duck-typed for this reason;
  if your suite exports a type another suite checks against, put it in
  the framework or in a module you do not reload.
- **Editing the framework needs a restart.** Reload covers suites.
  Changes under `weave/engine/`, `weave/canvas/` and the rest of the
  core are deliberately out of its scope.

## Versioning your nodes

Once other people have saved graphs using your nodes, the class is a
file format. Five class attributes describe it, and all of them default
so no existing node needs touching:

| Attribute | Meaning |
|---|---|
| `node_version` | Bump when the node's *behaviour* changes |
| `node_state_api` | Bump when what `get_state()` writes changes shape |
| `node_supersedes` | Old class names this class takes over |
| `node_renamed_ports` | Old port name → the port that replaced it; saved wires land on the successor |
| `migrate_state()` | Turns an older state dict into a current one |

Renaming or merging a port takes two halves. A saved node rebuilds its
ports from the port list in its state, so bump `node_state_api` and have
`migrate_state()` rewrite that list with
`weave.engine.migration.rename_saved_ports(state["inputs"], cls.node_renamed_ports)`
(or `"outputs"`); the loader then resolves each saved wire through
`node_renamed_ports`, and wires that merge onto the same pair of ports
become one.

`weave_lint node` enforces this against a committed manifest of the
previous revision: **WV520** for a missing declaration, **WV521** when a
node's persisted shape changed without a version bump, **WV522** for a
`migrate_state` that cannot handle the range it claims. WV521 also fires
when a *widget* your node binds changes what it persists — a widget
carries no version of its own, so the bump belongs on the node.

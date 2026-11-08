# Weave

<img width="400" height="280" alt="weave_logo" src="https://github.com/user-attachments/assets/fb399758-9079-4db5-8adf-b959256003f8" />

**Weave** is a modular, node-based PySide6 framework for the visual synthesis and execution of workflows. Build complex processing pipelines as a drag-and-drop node graph: wire typed ports, configure nodes with real Qt widgets, and execute the graph on a Qt-free engine that also runs headless.

- 🧩 **Node graph canvas** — drag-and-drop, minimap, search, undo
- ⚙️ **Qt-free execution engine** — graph, dataflow, serialization, headless mode
- 📦 **Registry + auto-discovery** — drop a package in place, its nodes register themselves
- 🔌 **Plugin architecture** — `numpy` ships in-repo; the **Silk** agent suite rides along as a git submodule
- 🎨 **Theming + widget toolkit** — `widgetcore` binding policies keep node UIs consistent
- 🧹 **`weave_lint`** — domain linter with node rules (`WVxxx`) and widget rules (`WVWxxx`)

## Requirements

- Python 3.12+
- [PySide6](https://pypi.org/project/PySide6/)
- [NumPy](https://pypi.org/project/numpy/) *(optional — needed by the bundled numpy plugin)*
- [Polars](https://pypi.org/project/polars/) *(optional — needed by the bundled polars plugin and the `DataFrame` port type)*

## Installation

Weave is **run in place** — there is no build system and nothing to install from the repo itself:

```bash
git clone --recurse-submodules https://github.com/opticsWolf/Weave.git
cd Weave
pip install PySide6 numpy polars
```

`--recurse-submodules` fetches the [Silk](https://github.com/opticsWolf/Silk) agent plugin. Cloned without it? Run `git submodule update --init`.

## Quick start

A runnable example app lives at the repo root:

```bash
python weave_gui_example_app.py   # full app: canvas in a dock + live log pane
```

## Repository layout

```
weave/                    the framework
├── canvas/               node graph canvas, view, minimap, interaction states
├── engine/               Qt-free core: graph, dataflow, serializer, headless, cancellation
├── node/                 node base classes, ports, threaded & multiprocess execution
├── widgetcore/           widget toolkit: WidgetCore, port roles, binding policies
├── widgets/              shared Qt widgets (sync buttons, file tree, code editor, …)
├── library/              built-in general-purpose nodes (code, files, display, …)
├── plugins/              plugin packages (see Plugins below)
├── registry/             NODE_REGISTRY, @register_node, search & metadata
├── panel/                panel / docking adapters
├── themes/               theme definitions + application bridge
├── resources/            icons and assets
├── contracts.py          typed core contracts (mypy-checked)
└── _discovery.py         package walking → node registration
weave_lint/               domain linter: node (WVxxx) + widget (WVWxxx) rules
tests/                    pytest suite (engine, headless, UI, multiprocess, perf)
docs/                     plans, rulebook, custom-node contract guidelines
```

## Writing a node

A node is a class decorated with `@register_node`; metadata as class vars, ports and UI built in `__init__`. Abbreviated from `weave/library/countdown_timer.py`:

```python
from weave.node.threaded import ThreadedManualNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole

@register_node
class CountdownTimerNode(ThreadedManualNode):
    node_class:       ClassVar[str] = "Demo"
    node_name:        ClassVar[Optional[str]] = "Countdown Timer"
    node_tags:        ClassVar[Optional[List[str]]] = ["timer", "manual", "threaded"]

    def __init__(self, title: str = "Countdown Timer", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_input("duration", datatype="float")
        self.add_output("progress", datatype="float")

        # 2. Node UI (real Qt widgets, bound to ports)
        self._widget_core = WidgetCore(layout=QFormLayout())
        self._widget_core.set_node(self)
        spin = QDoubleSpinBox()
        self._widget_core.register_widget(
            "duration", spin,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=10.0,
        )
```

Full contract (required class vars, port types, binding policies, threading rules):
[`docs/Weave_Custom_Node_Implementation_Guidelines - v6.md`](docs/Weave_Custom_Node_Implementation_Guidelines%20-%20v6.md)

## Plugins

Plugins are ordinary Python packages under `weave/plugins/`. On import, discovery walks each plugin package and registers every node it finds — import failures are reported loudly instead of being swallowed.

| Plugin | Location | Notes |
|---|---|---|
| **numpy** | `weave/plugins/numpy/` | bundled in-repo |
| **polars** | `weave/plugins/polars/` | bundled in-repo |
| **Silk** | `weave/plugins/silk/` | LLM agent suite; **git submodule** → [opticsWolf/Silk](https://github.com/opticsWolf/Silk), tracks `dev` |

Because Silk is a submodule, `weave/plugins/silk/` in a Weave checkout *is* the Silk repository checkout — develop there, push to Silk, then bump the pinned commit in Weave:

```bash
cd weave/plugins/silk
git checkout dev          # first time only
git add -A && git commit -m "..." && git push
cd ../.. && git add weave/plugins/silk && git commit -m "Bump Silk" && git push
```

Silk's runtime test suite lives inside the submodule (`weave/plugins/silk/tests/` — run `python -m pytest tests -q` from there); the seam tests that drive a real `Canvas` or `weave.registry` stay in Weave's `tests/`.

## Headless execution

`weave/engine` has **no Qt dependency**: you can construct graphs, wire ports, serialize, and evaluate them without a display or event loop — handy for scripting, testing, and CI. See `tests/test_headless.py` for a worked example.

## Linting & static analysis

```bash
ruff check .                          # general lint (config in pyproject.toml)
mypy                                  # scoped to the typed core

python -m weave_lint <paths...>       # node rules  (WVxxx)
python -m weave_lint widget <paths...>  # widget rules (WVWxxx)
```

Rulebook: [`docs/WEAVE_LINTER_RULEBOOK.md`](docs/WEAVE_LINTER_RULEBOOK.md)

## Testing

```bash
pip install pytest
pytest tests/
```

## License

[GNU Affero General Public License v3.0 (AGPL-3.0-only)](LICENSE); full
text in [`LICENSES/AGPL-3.0-only.txt`](LICENSES/AGPL-3.0-only.txt).

Code ported from other projects keeps its own licence alongside, listed in
[`rust/THIRD_PARTY_NOTICES.md`](rust/THIRD_PARTY_NOTICES.md). The Silk
plugin (`weave/plugins/silk/`, a separate repository included as a
submodule) is also AGPL-3.0-only and carries [its own LICENSE](weave/plugins/silk/LICENSE).

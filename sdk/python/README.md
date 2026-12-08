# weave-node-py

Weave's Python node SDK, standalone: declarative nodes, the `weave-node 1.3`
worker and the node linters, in one package with **no dependencies** and no
Qt. A node file written against it runs in any host that speaks
`weave-declaration-1` / `weave-node 1.3` — the Weave app, `weave-control`, or
a Python process of your own.

```sh
pip install ./sdk/python                  # from a checkout
uv pip install ./sdk/python               # or with uv

pip install ./weave_node_py-0.2.0-py3-none-any.whl   # a wheel from a release
pip install weave-node-py                 # from an index, once published
```

Every Weave release attaches the wheel and the sdist
(`weave_node_py-<version>-py3-none-any.whl`, `weave_node_py-<version>.tar.gz`)
to its GitHub Release, checksummed in the release's `SHA256SUMS.txt` — download
one from <https://github.com/opticsWolf/Weave/releases>, check it against that
file, and install it by path. The wheel is pure Python (`py3-none-any`), so the
same file installs on Windows, Linux and macOS.

`requires-python >= 3.10`. Nothing else is installed: NumPy, when it is
already there, only adds array ports.

## A node

Two ways to write one — as a function, or as a class.

### `@node`

The parameters become ports and controls. An annotated parameter is an input,
a default makes a control (a plain `2.0` becomes a `Float`; pass a control of
your own for labels, ranges and choices), and a parameter that is both makes
an input whose control stands in while the input is unconnected.
`outputs` names what it returns; a parameter named `ctx` receives the
`ComputeContext`.

```python
from weave.sdk import node, Float, Display

@node(outputs={"y": "float"}, category="Math", description="x times k",
      examples=[{"inputs": {"x": 2.0}, "params": {"k": 3.0}, "outputs": {"y": 6.0}}])
def Gain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
    return x * k
```

### `NodeDef`

For a node that needs main-thread hooks, saved state or a dynamic shape,
declare it as a class:

```python
from weave.spec import (NodeDef, Execution, Input, Output, Float, Display, Separator)

class ScaleNode(NodeDef):
    node_class = "Basic"
    node_subclass = "Math"
    node_name = "Scale"
    node_description = "Multiply a float by a factor"

    execution = Execution.ACTIVE                      # or MANUAL/THREADED/PROCESS
    inputs = (Input("x", "float"), Input("factor", "float"))
    outputs = (Output("y", "float"),)
    controls = (Float("factor", "Factor", default=2.0), Separator(), Display("status"))

    def compute(self, inputs, ctx):
        y = (inputs["x"] or 0.0) * inputs["factor"]
        ctx.display("status", f"y = {y:g}")
        return {"y": y}

    def get_state(self):                              # optional: saved with the graph
        return {}

    def set_state(self, state):
        ...
```

`compute` runs on a worker thread, in a worker process or headless for a
`THREADED`/`PROCESS` node: use `ctx` (`display`, `progress`, `stream`,
`is_cancelled`), never a UI. `structure_keys` + `structure()` declare ports
and controls that depend on state; see `weave.spec.structure`.

A definition is validated as its class is created, so a typo in `show_when` or
`on_click` fails at import.

## Running a node file in a worker

```sh
python -m weave.sdk.worker nodes.py     # weave-node 1.3 over stdin/stdout
```

The worker serves every `@node` and `NodeDef` the file defines: `hello`,
`describe`/`declarations`, `compute`, `on_action`, `on_finished`, `migrate`,
`facts`, `structure`, `release` and `bye`, with `display`, `progress`, `stream`
and `pulse` reaching the host as they happen and `ctx.is_cancelled()` obeying
a `cancel`. Standard output is the protocol, so anything a node prints goes to
standard error. A host starts one on a `.py` file and restarts it to reload;
a crash takes the worker down, not the host.

## Linting a node file

```sh
python -m weave.sdk.lint nodes.py            # findings as lines
python -m weave.sdk.lint --json nodes.py     # {"tier": 3, "findings": [...]}
python -m weave.sdk.lint --no-ruff nodes.py  # Weave's rules only
```

Tier 3 reads the source: Qt in compute code (`WL521`), Qt imported at the top
of a node module (`WL522`), hidden global state (`WL523`), blocking calls in a
main-thread hook (`WL524`), unseeded randomness or the clock in compute code
(`WL525`) and `print` in compute code (`WL526`). Ruff's findings join in as
`ruff:<code>` when Ruff is installed. Exit `0` clean or info only, `1`
warnings, `2` errors.

`python -m weave.sdk check nodes.py` also lints the declarations (tier 1), which
needs the `weave-lint` binary of a Weave checkout on `PATH`; without it the
declaration pass is skipped and tier 3 still runs.

## The same thing from Python

```python
from weave.sdk import load, definitions, declarations, check
from weave.spec import declare, lint

module = load("nodes.py")
declarations(module)        # weave-declaration-1 for every node in it
check("nodes.py")           # every tier's findings for the file
declare(Gain)               # one definition's declaration
lint(declarations(module))  # tier 1 (needs weave-lint)
```

## Layout

```text
src/weave/spec/     definitions: NodeDef, ports, controls, structure, declarations
src/weave/sdk/      @node, the worker, the linters, the Rust scaffolding tools
tests/              unittest, runnable against src/ alone
```

`src/weave/` is a PEP 420 namespace portion on purpose: another `weave`
distribution on the same `sys.path` composes with it instead of being
shadowed. Never add an `__init__.py` directly in `src/weave/`.

## Tests

```sh
cd sdk/python
PYTHONPATH=src PYTHONNOUSERSITE=1 python -m unittest discover -s tests -v
```

The suite is isolated from the rest of the repository: it imports `weave.spec`
and `weave.sdk` from `src/` only, and asserts that neither pulls in Qt, the
canvas, the engine or the Rust extension.

## Licence

AGPL-3.0-only. `sdk/python/LICENSE` — a copy of the repository's `LICENSE` —
ships inside the wheel (`*.dist-info/licenses/LICENSE`) and the sdist, and the
metadata declares the expression `AGPL-3.0-only`.

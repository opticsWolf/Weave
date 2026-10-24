# Writing Weave nodes in Python (`weave.sdk`)

`weave.sdk` is the Python SDK for Weave nodes. A node file is plain Python: no Qt and no Weave internals. The same file runs three ways:

| Where | Manifest entry | When |
|---|---|---|
| In process | `provider = "python"`, `module = "<package>"` | The default: the fastest, with NumPy, SciPy and Qt widgets. Reloads with the app. |
| In a worker process | `provider = "process"`, `path = "<package>/nodes.py"` | Crash-isolated, and hot-reloadable: a reload restarts the worker on the file as it is then. |
| As a WASM component | `provider = "wasm"`, `path = "bin/nodes.wasm"` | Sandboxed by the set's grants. Pure Python only (no NumPy); about 20 MB a component. |

## A node

```python
from weave.sdk import node, Float, Int

@node(outputs={"y": "float"}, category=("Math", "Scale"), description="x times k",
      examples=[{"inputs": {"x": 2.0}, "params": {"k": 3.0}, "outputs": {"y": 6.0}}])
def Gain(x: float, k: float = Float("k", "Factor", default=2.0, minimum=0.0)) -> float:
    return (x or 0.0) * k

@node(outputs={"out": "ndarray"}, description="a ramp of n points")
def Ramp(n=Int("n", "Points", default=16), ctx=None):
    ctx.progress(50)
    import numpy as np
    return np.arange(n, dtype=np.float64)
```

How a function's parameters become ports and controls:

- An annotated parameter (`x: float`) is an **input port**; its datatype comes from the annotation (`float`, `int`, `bool`, `str` → `string`, `list`, `dict`, `ndarray`, or a string naming any Weave port type).
- A default makes a **control**. A plain `2.0`, `3`, `True` or `"text"` becomes `Float`, `Int`, `Bool` or `Text`. Give a control yourself (`Float("k", "Factor", ...)`) for a label, range or step; its name must be the parameter's.
- Both together (`k: float = Float(...)`) make an input whose control stands in while it is unconnected.
- A parameter named `ctx` receives the `ComputeContext`: `ctx.progress(percent)`, `ctx.display(name, value)` and `ctx.is_cancelled()`.
- `outputs` takes a name, a list of names, or `{name: datatype}`. With one output, return its value; with several, return a dict, or a tuple in their order.
- `examples` are what the conformance lint (tier 2, `weave-conform`) runs. `capabilities` lists what the node uses beyond compute (`net`, `fs`, ...), checked against its set's. Bump `state_api` when the state a node saves changes shape.

Nodes that need more (dynamic ports, buttons, saved state on the instance) are classes: subclass `weave.sdk.NodeDef` and decorate it with `@weave.sdk.register`, as `docs/DECLARATIVE_NODES.md` describes.

## Checking a node file

```
weave lint nodes.py                        # tier 1 (declarations) + tier 3 (code) + Ruff; exit 0/1/2
weave lint plugin_folder/ --sarif -o lint.sarif
python -m weave.sdk declare nodes.py       # the declarations, as JSON
```

`weave lint` (also `python -m weave.lint`) is the one lint command: it sends Qt node classes to the WV rules and declarations, `NodeDef` and `@node` files to tiers 1 and 3, and runs Ruff once per file. See "One command" in `docs/WEAVE_LINTER_RULEBOOK.md`. `python -m weave.sdk check` and `python -m weave.sdk.lint` still run, as aliases for one release.

Tier 3's rules for Python:

| Rule | Severity | What |
|---|---|---|
| WL520 | error | the file does not parse |
| WL521 | error | Qt in compute code |
| WL522 | warning | the node module imports Qt at its top |
| WL523 | warning | compute code writes module-level state |
| WL524 | warning | a blocking call (`sleep`, network, `subprocess`) in a main-thread hook |
| WL525 | warning | unseeded randomness or the clock in compute code |
| WL526 | info | `print` in compute code |
| WL527 | error | the node file does not import (`weave lint`, before tier 1) |

These were WL500 to WL506 until 2026-10-24. They were renumbered because tier 1's state-manifest rules are WL501 to WL504, and one SARIF file now holds both.

When Ruff is installed, its findings (`E9`, `F`, `B`) join as `ruff:<code>`.

## In a worker

Weave starts `python -m weave.sdk.worker nodes.py` for a `process` component whose path is a `.py` file. The worker speaks `weave-node 1.1`'s child-process binding (`rust/crates/weave-contracts/contracts/weave-node/1.1/process.md`), the same as a Rust process component:

- Large arrays travel through shared memory.
- Each compute gets a fresh instance of the node.
- A crash fails only that compute; the next one starts a new worker.
- Standard output carries the protocol, so a node's `print` goes to the log.

To try a worker by hand: `python -m weave.sdk serve nodes.py`.

## As a WASM component

```
pip install componentize-py
python -m weave.sdk component nodes.py -o bin/nodes.wasm
```

The build takes about 13 s. The first load compiles the component, about 8 s; Weave caches the compiled code, so later loads take about 0.2 s. A node that imports NumPy or any other C extension cannot be built this way: run it in a worker instead. Arrays reach a component node as Python lists.

## Porting a node to Rust

A declared kind scaffolds a Rust guest crate (`weave.sdk.rust`, P6):

```
python -m weave.sdk scaffold-rust nodes.py -o crates/sum_squares --kind SumSquares
```

The crate has one `#[derive(Node)]` struct whose fields are the kind's ports and controls (a control that also takes a wire becomes a parameter), its examples as conformance cases, and a `compute` that is left for you to write. It builds to every provider: `--features library` for a native library, `--features process` for a child process, `--target wasm32-wasip2` for a WASM component. From Python:

```python
from weave.sdk import rust
built = rust.build("crates/sum_squares", "native")          # cargo; compile errors as findings
rust.write_set("sets/dev", "dev", built.artefact)           # bin/ and the [[component]] entry
report = rust.check("crates/sum_squares", built, "sets/dev", plugin="dev")
report["ok"], report["tiers"][1], report["tiers"][2], report["tiers"][3]
```

`check` runs tier 1 on what the build declares (`weave-component --declarations`), tier 2 by running the examples on the build (`weave-conform`), and tier 3 over the source (`weave-lint-rust`, with Clippy). Silk's `node-dev` tools drive the same steps for an agent.

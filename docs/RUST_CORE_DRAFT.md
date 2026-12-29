# Rust engine core — first draft

Step 2 of the Rust roadmap. Step 1 split node logic from UI (`weave.spec`, `docs/DECLARATIVE_NODES.md`). This draft moves the **engine** into Rust and keeps everything else where it is:

- **Rust:** wiring, dirty propagation, lazy pull, node states, caches, errors and scheduling (`crates/weave-core`).
- **Python, unchanged:** node declarations (`NodeDef`), the canvas and the panels.
- **Either language:** a node's `compute`. It is a native Rust kernel or the definition's own Python method, under the same engine rules.

It is a draft that runs: 26 Rust tests, 15 parity tests against the Python engine, and a benchmark. It does not touch the canvas yet; see [Next steps](#next-steps).

## Layout

```
rust/
  Cargo.toml                 workspace
  crates/weave-core/         the engine, no Python, no GUI
    src/value.rs             Value: native scalars/containers + opaque host objects
    src/types.rs             port types, wire rules, casts   (PortRegistry)
    src/node.rs              NodeSpec (declaration) + Kernel (compute) + Context
    src/engine.rs            the engine                      (DataFlowCore + HeadlessNode)
    src/topo.rs              closure, topological order, levels (graph.py)
    src/kernels/             native kernels + catalog (python_math ported)
    src/serial.rs            weave-headless-1.0 files        (engine/serializer.py)
    src/bin/weave-run.rs     run a graph file with no Python
    tests/engine.rs          semantics, rule by rule
  crates/weave-py/           pyo3 bindings -> Python module `weave_rs`
  bench/bench.py             timings against the Python engine
weave/engine/rust_backend.py RustGraph: host NodeDefs on the Rust engine
tests/test_rust_backend.py   parity with the Python engine
```

## Build

```bash
cd rust
cargo test --workspace --release        # Rust tests
cd crates/weave-py
maturin build --release                 # wheel (abi3: any CPython >= 3.10)
pip install ../../target/wheels/weave_rs-*.whl
cd ../../.. && pytest tests/test_rust_backend.py && python bench/bench.py
```

Pinned to pyo3 0.29; it also builds unchanged against 0.30.1. Weave works without the extension: `weave.engine.rust_backend` imports without it, `available()` reports whether it is installed, and the parity tests skip.

## How it maps

| Python today | Rust draft |
|---|---|
| `DataFlowCore` (`engine/dataflow.py`) | `weave_core::Engine` |
| `HeadlessNode`, `connect`, `run_graph` | `Engine::add_node`, `connect`, `run` |
| `weave.engine.graph` | `weave_core::topo` |
| `PortRegistry.get_converter`, `convert_for_port` | `TypeRegistry::conversion`, `Engine::convert` (+ cast hook) |
| `ParamStore` / `WidgetCore` value fallback | node parameters with a `Role` |
| `NodeDef.compute(inputs, ctx)` | `Kernel::compute(inputs, ctx)` |
| `ComputeContext` | `Context`; `weave_rs.ComputeContext` for Python kernels |
| `engine/serializer.py` | `weave_core::serial` (same JSON) |

A `Generic` (`any`) output may also wire to any typed input except `Exec` and `Dummy` (`Conversion::ByValue`): the engine checks and converts the arriving value by its own runtime type, using the same rules as a typed wire. Native casts into `Bool` accept `Int`/`Float` (0 is false, NaN errors) and `"true"`/`"false"` text (trimmed, case-insensitive; other text errors).

### Rules ported one for one

All of these are covered by tests:

- `set_dirty` stops at a node that is already dirty.
- The downstream walk is a worklist and expands a node only on a clean→dirty change.
- The pull keeps a `visited` set, and a cycle is served from the cache.
- Manual nodes are not evaluated by a pull.
- Inputs are gathered in this order:
  - a connected input pulls upstream and casts the value;
  - an unconnected input falls back to its `BIDIRECTIONAL`/`INPUT` parameter;
  - `INTERNAL` parameters are added;
  - upstream data wins.
- The four `DisabledBehavior`s; a `PROPAGATE_DISABLED` marker reaches downstream as `None`.
- `PASSTHROUGH` matches by name, then by index with a type check, then takes the first non-`None` input.
- A failed `compute`:
  - records the message, traceback and exception object;
  - keeps the old values, marked invalid;
  - leaves the node dirty, in `ERROR`, until the next success.
- A scalar result is normalized; a scalar from a node with several outputs is an error.
- On success the cache is swapped atomically, then downstream is marked dirty.

## Design decisions

1. **The engine owns the graph.** Nodes are integer handles, not Python objects. The canvas will hold a handle per node instead of being the node (see Next steps).

2. **Values: native where Rust must read, opaque otherwise.**
   - `None`, `bool`, `int` (within `i64`), `float` and `str` become native values.
   - Everything else stays the *same Python object* and travels as `Value::Opaque`: lists, dicts, arrays, frames, NumPy scalars, any object. Nothing is copied between Python nodes, and identity is preserved (tested: `inputs["x"] is marker`).
   - A native kernel that needs such a value as data calls `value.native()`. That converts lists, tuples, dicts and NumPy scalars on demand.

3. **Declarations stay Python; kernels are per node.**
   - A `NodeDef` can name a native kernel: `rust_kernel = "weave.math.arithmetic"` (added to the two `python_math` nodes).
   - `RustGraph.add()` uses it only if the kernel's ports, controls, roles and defaults equal the definition's. Otherwise it logs why and runs the Python `compute`.
   - Every other host ignores the attribute, so nodes can move to Rust one at a time with no change for users.

4. **Evaluation is three steps.**
   - `prepare(node) -> Job`: gather inputs on the engine's thread.
   - `Job::run()`: compute on any thread; it touches nothing but the job.
   - `finish(job)`: apply the result on the engine's thread.

   This is exactly what `ThreadedNode` does today with Qt signals, so the GUI keeps its worker model. `run_parallel` is built on the same split: it groups the dirty graph into dependency levels and computes each level's jobs on a rayon pool. A graph with a cycle runs sequentially.

5. **The pull is a loop, not recursion.** The engine first plans the depth-first post-order the Python recursion would evaluate, then runs it as a loop. The nodes, their order and the `visited` semantics are the same, and there is no depth limit (a 200,000-node chain is tested). See [Findings](#findings-about-the-current-python-engine): this fixes a real bug.

6. **Events for a GUI.** With `record_events(True)` the engine queues `Dirty`, `Evaluated`, `Failed` and `Display` events, which a host drains with `take_events()`. A canvas schedules repaints and evaluations from these instead of overriding `set_dirty`.

7. **Casts follow the registry.**
   - The built-in type table and cast pairs match `setup_default_ports`. `RustGraph` syncs custom types and casts from the live `PortRegistry`.
   - Four casts are native: Int→Float, Bool→Float, Bool→Int, Bool→String.
   - The others call Python's `convert_for_port` through a hook that is told where the compute will run (`main` or `thread`), so the QPixmap and process rules still apply.

8. **Threads and the GIL.**
   - A Python kernel holds the GIL while it computes; a native kernel never needs it.
   - `run_parallel` and `Job.run` release the GIL.
   - The engine is behind a mutex taken with `try_lock`. A call while another thread is inside it, or from a kernel calling back into its own engine, raises `RuntimeError("engine busy")` rather than deadlocking (tested).

## Parity results

**Engine.** One graph mixes a plain source, native kernels and Python kernels. Run in both engines, it gives the same outputs, displays, errors and number of `compute` calls. That holds for a full run, for a single-parameter edit (only the edited branch reruns), and with `run_parallel`.

**Files.** A file saved by Python's `save_graph`:
- loads and runs on the Rust engine;
- runs with **no Python at all** in `weave-run`, and saves back byte for byte;

and a file saved by `RustGraph` loads and runs in Python.

**Native math kernels.** Compared with Python `compute` over a grid of 17 awkward values: signed zeros, ±inf, NaN, overflow, domain errors, 1e300, subnormals.

| Kernel | Exact (result and status text) | Documented differences |
|---|---|---|
| Arithmetic (15 ops) | 4,141 of 4,335 cases | 19 complex powers; 175 integers beyond `i64` |
| Unary (21 ops) | 345 of 357 cases | 12 integers beyond `i64` |

To get there, the kernels port CPython's `float_pow` and `float_rem` and reproduce Python's error messages (`math domain error`, `math range error`, `(34, 'Numerical result out of range')`, `complex exponentiation`).

The two documented differences:
- **Complex powers.** A negative base to a fractional power is complex in Python. The status text matches; the native result is `NaN`.
- **Big integers.** Integer results beyond `i64` (e.g. `floor(1e300)`, GCD of huge values) are floats or an "integer too large" error, where Python has big ints.

## Benchmarks

Measured with `python bench/bench.py` on this sandbox: 2 CPUs, release build.

| | Python engine | Rust engine, Python `compute` | Rust engine, native kernels |
|---|---|---|---|
| Run a 2,000-node arithmetic chain | 35 ms | 8 ms | 4.4 ms (**8×**) |
| Dirty-propagate through 2,000 nodes | 2.7 ms | — | 0.23 ms (**12×**) |
| Lazy pull, deep chain | **wrong result** past ~200 nodes | — | 200,000 nodes, correct, 0.6 s |
| 8 independent CPU-bound nodes | — | — | `run_parallel` 1.8× on 2 CPUs |

Most of the Python engine's cost is the engine itself, not the nodes: the same Python `compute` functions run 4× faster under the Rust engine. The native path has not been tuned yet: it allocates per pull, clones strings and looks ports up by name.

## Findings about the current Python engine

1. **A deep lazy pull silently returns a wrong value.**
   - `request_data` recurses through about 5 frames per node, so pulling through a chain deeper than about 200 nodes hits the recursion limit mid-pull.
   - `evaluate` catches the `RecursionError` as an ordinary compute error, and the pull carries on with stale values.
   - Example: a 300-node `+1` chain pulled from scratch returns 194–195 instead of 301, with only a log line. `run_graph` (topological order) is not affected.
   - The Rust core plans the pull and loops instead.
2. **Headless graphs do not cast; canvas graphs do.** `HeadlessPort` has no `port_type`, so `convert_for_port` returns the value unchanged. An Int→Float wire delivers an `int` headless and a `float` on the canvas. `RustGraph(casts=False)` reproduces the headless behaviour; the default follows the canvas.
3. **A failing `PASSTHROUGH` node loses passthrough.** Any compute error sets `ERROR`, and the next success sets `NORMAL`. The draft reproduces this for parity, but it is probably not intended.

## Deliberate differences and limits of the draft

- **`set_state`** is engine API here: disabling snapshots the valid cache and dirties downstream. In Python this lives in the Qt layer (`BaseControlNode`).
- **Static definitions only.** Dynamic shape (`structure_keys`, `StructureTracker`) still needs Python; `RustGraph.add()` refuses a dynamic definition. Two ways forward:
  - (a) port `facts`/`structure` application to the engine (add/remove/retype ports, parking);
  - (b) keep `structure()` in Python and give the engine a "reshape" callback after evaluation.

  (a) is the long-term answer; (b) is a weekend.
- **Not hosted yet:** `Action` controls, `on_finished` hooks, `ui.*` from kernels, node groups, undo, process execution, streams' throttling.
- **No canvas integration yet.** Canvas nodes still run on `DataFlowCore`.

## Next steps

1. **Canvas on the engine.**
   - A `NodeDataFlow` façade that forwards to an engine handle; the canvas keeps one `weave_rs.Engine`.
   - `ThreadedNode` maps to `prepare` → `Job.run` on its worker → `finish`.
   - `set_dirty` scheduling and repaint come from `take_events()`.
   - Port this behind a flag, node class by node class, with the existing canvas tests as the referee.
2. **Dynamic structure** in the engine: port add/remove/retype with wire and value parking (the semantics are specified and tested in `tests/test_spec_dynamic.py`).
3. **Native kernels** for the hot nodes:
   - NumPy nodes via `rust-numpy`, zero-copy on `Value::Opaque` arrays;
   - polars via `pyo3-polars`.

   Each one keeps its `NodeDef` and gains `rust_kernel`.
4. **Undo as engine operations.** Commands become (op, inverse) pairs on handles, which also makes them testable headless.
5. **Free-threaded Python (3.14t).** Python kernels could then compute in parallel too; the engine is already `Send` and lock-guarded.
6. **GUI in Rust (long term).** `weave-core` has no Qt or Python dependency. A Rust GUI talks to it through the same handles, parameters and events the canvas will use.

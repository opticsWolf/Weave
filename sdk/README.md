# Weave's plugin SDKs

A node kind is **a declaration and a function**. The declaration says what the
node is (its ports, controls, metadata, examples, saved state); the function is
its compute. Weave reads the first and calls the second. Each SDK speaks the
weave-node contract for the bindings and revisions it supports.

```text
sdk/rust/weave-node/        a crate that builds to a WASM component, a native
                            library, a child process or a compiled-in kernel
sdk/python/                 the Qt-free Python worker SDK (weave-node-py)
sdk/c/                      weave_node.h and a CMake example: any C or C++ code
sdk/ts/                     @opticswolf/weave-node: TypeScript over stdio
```

| Surface | SDK | Written in | Runs as | Weave loads it |
|---|---|---|---|---|
| **Compiled-in kernel** | `sdk/rust/weave-node` | Rust | in Weave's process, no boundary | a `native` component naming a `crate` |
| **WASM component** | `sdk/rust/weave-node` | Rust → `wasm32-wasip2` | wasmtime, WASI Preview 2 | `--features plugins-wasm`, a `wasm` component |
| **Native library** | `sdk/rust/weave-node` (`--features library`), `sdk/c` | Rust, C, C++ | `dlopen`ed into Weave's process | a `native` component naming a `path` |
| **Child process** | `sdk/rust/weave-node` (`--features process`), `sdk/python`, `sdk/ts` | Rust, Python, TypeScript | its own process, over pipes | a `process` component naming a `path` |
| **WIT contracts** | `crates/weave-contracts/contracts/weave-node/2.0/` | WIT | — | the world your component exports |

Pick by what you already have and what the node needs:

- **Rust, and the node is fast or needs threads** → a compiled-in kernel or a
  native library. No serialisation on the boundary.
- **Rust, and you want the sandbox** → a WASM component. Same crate.
- **Python you already have** → the Python worker. NumPy, when it is installed,
  adds array ports; nothing else is needed.
- **C or C++, or a library you cannot rewrite** → `sdk/c`'s `weave_node.h`.
- **Everything else** → a child process speaking the framed protocol by hand, in
  any language. `sdk/ts` is a worked example of that, and the protocol is short.

The rest of this file is the shared part: the contracts, the plugin set, one
example per language, and the CLI that checks all of it.

## The contracts, and where they live

Every boundary is one versioned contract, and **`crates/weave-contracts` is the
single source of truth**. The SDKs copy from it, never the other way round:

| Contract | Revision | What it is | Where the SDKs keep it |
|---|---|---|---|
| `weave-node` | **2.0** | what a kernel is: the WIT world, the C ABI, the process frames | `sdk/rust/weave-node/wit/`, `sdk/c/include/weave_node.h`, `sdk/ts/src/index.ts` |
| `weave-declaration` | **2.0** | a node declaration (`weave-declaration-2`) as JSON Schema | the declaration builders in every SDK |
| `weave-plugin` | **1.3** | `weave-plugin.toml`, a plugin set's manifest (`[[port_type]]` declarations) | every example set's manifest |

The revision table lives in `crates/weave-contracts/src/lib.rs`: each revision's
files are embedded with `include_str!`, the digest of a frozen revision is
recorded, and `cargo test -p weave-contracts` holds every one of them. Two of
those tests are worth knowing about:

- a frozen revision is byte-for-byte what it was frozen as, so **editing a
  frozen contract fails the build** — a change is a new revision;
- `sdk/c/include/weave_node.h` must equal
  `crates/weave-contracts/contracts/weave-node/2.0/weave_node.h` byte for byte,
  so the header an SDK ships can never drift from the contract it claims.

The rules a revision follows: it is a folder; a minor revision only adds; a
component records the revision it was built against (`contract = "weave-node
2.0"`); drafts bind only with `WEAVE_CONTRACT_DRAFTS=1`; retirement is announced
one release ahead; every provider carries its revision — in a manifest entry, a
library symbol (`weave_node_revision`), a handshake (`hello`) or a WIT package
version.

## A plugin set

A set is a folder with a `weave-plugin.toml` and the code it names:

```toml
format = "weave-plugin 1.1"

[plugin]
publisher = "acme"
id = "acme.audio"
version = "0.1.0"
weave = ">=0.3, <0.4"
name = "Acme Audio"

[[component]]
id = "acme.audio.workers"
provider = "process"           # native, wasm, process, or python
path = "nodes.ts"              # the artefact, relative to the set
contract = "weave-node 2.0"    # the revision it was built against
nodes = ["Gain", "Clip"]
```

`publisher` and `id` make the set's full id (`acme/acme.audio`); the kinds it
registers are namespaced by it. `[capabilities]` is what the set asks for beyond
compute — `fs`, `net`, `secrets`, `threads`, `gpu`, `subprocess`, `ipc`,
`control-api` — granted per project, and asked again when a set starts asking
for something new. `sha256` pins a component's bytes when the set is not a
checkout.

```bash
weave-dev scaffold ts my-set      # a set to start from: rust, c, cpp, ts, python
cd my-set
weave-dev check .                 # the manifest, the declaration and the source
weave-dev build .                 # Rust and C/C++; TypeScript and Python run from source
weave-dev conform .               # the declaration's examples, in the harness
weave-dev serve .                 # a headless Weave with the set loaded
```

`weave-dev check` is the loop to stay in: it lints the manifest (`WL3xx`), the
declaration (tier 1, the `WV` rules) and the source (tier 3 — Weave's rules,
plus `clippy`, `clang-tidy`, `tsc` or Ruff when they are installed). Exit `0` is
clean, `1` is an error finding, `2` is a usage error. `conform` and `prove` are
tier 2: the first runs each kind's `examples`, the second holds a candidate
implementation to a reference one over them and their scaled variants.

## One node, five ways

`Gain` — an input `x`, a control `k`, an output `y = x * k`, one example — in
each surface. Every one of them declares the same thing, so the same graph
loads whichever you built.

### Rust: `sdk/rust/weave-node`

One crate, four targets: `weave-dev build . --target wasm` (or `library`, or
`process`), or an ordinary dependency of a host to compile the kernel in.

```rust
use weave_node::prelude::*;

#[derive(Default, Node)]
#[node(kind = "Gain", class = "Custom", state_api = 2,
       example = r#"{"inputs": {"x": 3.0}, "params": {"k": 2.0}, "outputs": {"y": 6.0}}"#)]
pub struct Gain {
    #[input(description = "The value to scale")] x: f64,
    #[param(default = 2.0, min = -100.0, max = 100.0, step = 0.5, label = "Gain")] k: f64,
    #[output(description = "x times the gain")] y: f64,
}

impl Compute for Gain {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        self.y = self.x * self.k;
        Ok(())
    }
}

weave_node::export!(Gain);
```

#### A control of your own (draft)

A node can show several of its controls as one component: sliders, tabs and
groups, or a drawing with handles. You describe it in JSON, Weave draws it.

```rust
#[param(kind = "x-acme.range", role = "DISPLAY",
        owns = &["low", "high"], view = "../views/range.json")]
range: Json,
```

`owns` names the controls that get no row of their own. The format is in
[`docs/PLUGIN_COMPONENTS_PLAN.md`](../docs/PLUGIN_COMPONENTS_PLAN.md), and
[`plugins/component-lab`](../plugins/component-lab) has nine nodes to copy from.
`weave-lint` checks a view (WL131 to WL137). Unlike other errors, one in a view
does not stop the plugin from loading: the node shows its ordinary rows.

### Python: `sdk/python`

```python
from weave_node import node, Float

@node(outputs={"y": "float"}, category="Math", description="x times k",
      examples=[{"inputs": {"x": 2.0}, "params": {"k": 3.0}, "outputs": {"y": 6.0}}])
def Gain(x: float, k: float = Float("k", "Gain", default=2.0)) -> float:
    return x * k
```

```bash
pip install ./sdk/python
python -m weave_node.worker nodes.py      # weave-node 2.0 over stdin/stdout
```

### C and C++: `sdk/c`

The library implements the functions `weave_node.h` declares; the declaration
travels as JSON from `weave_node_declarations`, and `compute` fills a
`WeaveResult`.

```c
#include "weave_node.h"

WEAVE_EXPORT void weave_node_compute(WeaveBytes kind, WeaveNamed *inputs, size_t count,
                                     WeaveBytes params, const WeaveBytes *state,
                                     const WeaveHost *host, WeaveResult *out) {
    double x = 0.0, k = 2.0;
    /* read "x" from inputs, "k" from params, write y = x * k into out */
    ...
}
```

```bash
cd sdk/c/examples/gain && cmake -S . -B build && cmake --build build
```

Read [`sdk/c/README.md`](c/README.md) before writing one: the five rules in the
header (no language types, free what you allocated, never unwind, no unload, name
your revision) are what keeps two builds by different compilers interoperable.

### TypeScript: `sdk/ts`

```ts
import { defineNode, float, port, serve } from "@opticswolf/weave-node";

serve(defineNode({
  kind: "Gain",
  inputs: [port("x", "float", "The value to scale")],
  outputs: [port("y", "float", "x times the gain")],
  controls: [float("k", { label: "Gain", default: 2, minimum: -100, maximum: 100 })],
  examples: [{ inputs: { x: 3 }, params: { k: 2 }, outputs: { y: 6 } }],
  compute: (inputs, ctx) => ({ y: Number(inputs.x ?? 0) * Number(ctx.params.k ?? 2) }),
}));
```

```bash
node nodes.ts             # Node 23.6 or later: no build, no install
```

### WASI Preview 2: the WIT world

A component exports the `weave:node@2.0.0` world — `describe`, `compute`,
`declarations`, `migrate`, `facts`, `structure`, `on-action`, `on-finished`,
`compute-instance`, `release-instance` — and imports `host` for `status`,
`progress`, `display`, `stream`, `cancelled` and the rest. The files are
[`types.wit`](../crates/weave-contracts/contracts/weave-node/2.0/types.wit),
[`host.wit`](../crates/weave-contracts/contracts/weave-node/2.0/host.wit) and
[`node.wit`](../crates/weave-contracts/contracts/weave-node/2.0/node.wit).

```bash
rustup target add wasm32-wasip2
weave-dev build my-set --target wasm
```

Building against WIT by hand works the same way with any language's
`wit-bindgen`, since the world is the contract: nothing in the SDKs is
privileged. A weaver that only adds functions stays a 2.0 minor; anything else
is a new revision.

## What a node can say while it runs

The four bindings deliver the same events; only the syntax differs. Every one
goes through `Ctx` in Rust and Python, `ctx` in TypeScript, and `WeaveHost` in C:

| | Meaning |
|---|---|
| `status(text)` | a one-line status on the node |
| `progress(done)` / `progress(done, message)` | how far it is, 0 to 1, with an optional label (1.3) |
| `display(name, value)` | show a value in a display control while it computes (1.3) |
| `stream(port, value)` | send a value on an output port before returning (1.3) |
| `pulse(port)` | fire an exec output (1.3) |
| `cancelled()` | whether Weave asked this compute to stop |
| `set_state(state)` | replace the state the node saves |

Hooks — `facts`, `structure`, `on_action`, `on_finished` — are 1.3's (carried into
2.0) dynamic
shape and lifecycle: `facts` reads the values that reached the node, `structure`
decides the ports and controls they imply, and the two action hooks return
effects (`set`, `enabled`, `label`, `busy`, `pulse`, `execute`, `display`).

None of them may write to standard output: in a child process it is the
protocol, and in the app it is Weave's own (the control API's, when it serves
over stdio). Log to standard error (`WL531` for TypeScript, `WL541` for C).

## Testing an SDK

| SDK | Command |
|---|---|
| `sdk/rust` | `cargo test -p weave-node` |
| `sdk/python` | `cd sdk/python && PYTHONPATH=src python -m unittest discover -s tests -v` |
| `sdk/ts` | `node --test sdk/ts/tests/worker.test.mjs` (no install) |
| `sdk/c` | `weave-dev check sdk/c/examples/gain`, and `cargo test -p weave-contracts` for the header |
| the contracts | `cargo test -p weave-contracts` |

Then the same three commands for any set you write: `weave-dev check .`,
`weave-dev conform .`, `weave-dev serve .`.

## Licence

AGPL-3.0-only, for every SDK here and for the sets you build with them. See the
repository's [`LICENSE`](../LICENSE); a set is free to carry its own, and
`weave-plugin.toml` names it.

## Files a program brings

A program that ships shared libraries puts them in its own folder (`bin/`).
Weave runs a copy of the program, so that a rebuild can replace the original,
and copies those libraries with it. For the set's other files, read
`WEAVE_PLUGIN_DIR`: the folder of `weave-plugin.toml`. The program's own path
does not lead there.

## Service processes

The Rust and TypeScript SDKs expose `process::serve_service` and
`serveService` for weave-node 2.0. The Python worker negotiates 2.0 when
Weave starts a manifest component in service mode. A Python service file
may export `weave_rpc(method, params, cancelled, control)`,
`weave_event(event)`, and `WEAVE_CONTRACTS`.

Service RPC handlers receive cancellation and can call the host's granted
control channel while other requests run. A Rust service can also supply
a `DetachedHandler` that returns a job for selected node kinds. The SDK
tags its stream, display, progress, pulse and terminal result with the
instance, and the job can check cancellation through `DetachedContext`.

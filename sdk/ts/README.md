# Weave's TypeScript SDK

`@opticswolf/weave-node` is `weave-node 1.3`'s child-process binding in
TypeScript: a node file declares its kinds and calls `serve`, and Weave runs it
as `node FILE` and talks to it over pipes. **No runtime dependencies** — only
Node's own standard library — and no build step, because Node 23.6 or later
strips the types from a `.ts` file as it loads it.

```bash
node nodes.ts             # the worker, by hand: it says hello, then waits
```

A node kind is a declaration and a function:

```ts
import { defineNode, float, port, serve } from "@opticswolf/weave-node";

const gain = defineNode({
  kind: "Gain",
  meta: { description: "Multiplies its input by a gain." },
  inputs: [port("x", "float", "The value to scale")],
  outputs: [port("y", "float", "x times the gain")],
  controls: [float("k", { label: "Gain", default: 2, minimum: -100, maximum: 100, step: 0.5 })],
  examples: [{ inputs: { x: 3 }, params: { k: 2 }, outputs: { y: 6 } }],
  compute(inputs, ctx) {
    return { y: Number(inputs.x ?? 0) * Number(ctx.params.k ?? 2) };
  },
});

serve(gain);
```

```text
src/index.ts                the SDK: builders, the wire codec, the worker loop
examples/gain/nodes.ts      the kind above, with a display control
examples/gain/weave-plugin.toml  the plugin set that runs it
tests/worker.test.mjs       node --test, no install
```

From a checkout, import it by path (`../../src/index.ts`) or install the folder
(`npm install ./sdk/ts`), which is what you want when the set should track this
SDK.

## In a set: vendored, not copied

`weave-dev scaffold ts my-set` writes `src/weave_node.ts` — **this module,
vendored**: `weave-dev` embeds `sdk/ts/src/index.ts` with `include_str!` and
writes it out as the set's runtime, so `examples/gain/nodes.ts` and a scaffolded
`src/nodes.ts` import one implementation, not two that drift. The vendored file
is rewritten by every `scaffold`, so a set picks up the runtime it was scaffolded
with; the files the author edits (`src/nodes.ts`, `package.json`,
`tsconfig.json`, `weave-plugin.toml`) are kept unless `scaffold` is given
`--force`.

Because the vendored copy *is* the source file, the names a set imports are this
README's: `PortDecl` and `ControlDecl` (through `port(...)`, `float(...)` and the
other builders). A set scaffolded before this change carries the older
hand-written `src/weave_node.ts`, where those two types were called `Port` and
`Control`; re-scaffold the set to replace it. If the set's own `src/nodes.ts`
spelled the types out, rename them (`Port` → `PortDecl`, `Control` →
`ControlDecl`) or switch to the builders — `weave-dev scaffold ts my-set --force`
rewrites `nodes.ts` too, if the set has nothing worth keeping. A set that is
never re-scaffolded keeps its copy and keeps working as it did.

## The declaration

`defineNode` keeps the defaults `weave-declaration-1` fills in, and
`declarationOf(def)` gives the object Weave reads: `format`, `kind`, `module`,
`language`, `provider` (`process`), `source` (`definition`), `meta`, `execution`,
`inputs`, `outputs`, `controls`, `structure`, `capabilities`, `examples`,
`state`. `meta.class` defaults to `Custom` and `meta.title` to the kind.

The builders are typed against that contract's schema:

| Builder | Makes |
|---|---|
| `port(name, datatype, description?)` | an input or output port |
| `float(name, options)` / `integer(name, options)` | a numeric control (`minimum`, `maximum`, `step`, `decimals`, `suffix`, `show_when`) |
| `toggle(name, options)` | a checkbox |
| `text(name, options)` | a text field (`multiline`, `placeholder`) |
| `choice(name, values, options)` | one of a fixed list |
| `display(name, options)` | where `ctx.display` writes (`format`: `plain`, `markdown`, `code`, `diff`, `table`, `plot`) |
| `button(name, options)` | a button that calls the node's `on_click` action |
| `separator(label?)` | a layout row |

`structureKeys` plus `structure(facts, state)` declare a shape that depends on
a value: `facts` reads the values that reached the node, `structure` returns the
ports and controls they imply.

## What a compute can say

`compute(inputs, ctx)` returns the output ports' values; `ctx` reports while it
runs:

```ts
compute(inputs, ctx) {
  ctx.status("reading");                       // a one-line status on the node
  ctx.progress(0.5, "half way");               // 0 to 1, with an optional label
  ctx.display("status", "y = 6");              // into a display control
  ctx.stream("y", 6);                          // an output port, before returning
  ctx.pulse("done");                           // fire an exec output
  if (ctx.cancelled()) return {};              // Weave asked this compute to stop
  ctx.setState('{"seen": 1}');                 // replace the state the node saves
  return { y: 6 };
}
```

`params` are the persisted controls' values and `state` is what the node saved
last time, or `null`. `on_action` and `on_finished` get a `Ui` instead, whose
effects change the node: `ui.display`, `ui.set`, `ui.setEnabled`, `ui.setLabel`,
`ui.setBusy`, `ui.pulse`, `ui.execute`.

`migrate(from, state)` brings state saved under an older `stateApi` forward.

## The wire protocol

Each message is one frame, either direction:

```text
u32 little-endian   length of the header
header              a UTF-8 JSON object with an "op"
u64 little-endian   length of the payload
payload             bytes: array elements sent inline, often empty
```

A value in a header is a one-key object — `{"none": null}`, `{"bool": true}`,
`{"int": 3}`, `{"float": 0.5}`, `{"float": "nan" | "inf" | "-inf"}`,
`{"text": "..."}`, `{"json": "<JSON text>"}`, `{"array": {...}}`. An array's
elements are row-major, little-endian, booleans one byte each, complex numbers a
`(real, imaginary)` pair: Arrow's values buffer. They travel either in the
frame's payload (`"offset"`/`"len"`, arrays under 4096 bytes) or in a
shared-memory file (`"shm"`, `"len"`) that the sender writes and the receiver
maps and unlinks — `/dev/shm` on Linux, the temporary directory elsewhere.

| Host → child | Child → host |
|---|---|
| `describe` | `declarations` |
| `compute` (`kind`, `inputs`, `params`, `state`) | `status`, `progress`, `display`, `stream`, `pulse`, `set_state`, then `result` or `error` |
| `cancel` (any time during a compute) | — (the kernel's `ctx.cancelled()` turns true) |
| `migrate` (`kind`, `from`, `state`) | `migrated` or `error` |
| `facts` (`kind`, `values`, `state`) | `facts_result` or `error` |
| `structure` (`kind`, `facts`, `state`) | `structure_result` or `error` |
| `on_action` (`kind`, `action`, `params`, `cached`, `state`) | `hook_result` or `error` |
| `on_finished` (`kind`, `params`, `cached`, `state`) | `hook_result` or `error` |
| `threads`, `release`, `bye` | — (`bye` exits) |

The child speaks first: `{"op": "hello", "revision": "weave-node 1.3", "pid":
n}`. The full document is
[`crates/weave-contracts/contracts/weave-node/1.3/process.md`](../../crates/weave-contracts/contracts/weave-node/1.3/process.md).

## Running it elsewhere

Weave starts a `process` component with `node`, so Node 23.6 or later is what a
set needs at load time. The worker is plain TypeScript over `node:fs`,
`node:os`, `node:path` and `process`, so starting it yourself works anywhere
those exist:

```bash
node nodes.ts                                    # Node 23.6+, no flags
npx tsx nodes.ts                                 # an older Node, through tsx
bun nodes.ts                                     # Bun runs .ts directly
deno run --allow-read --allow-write nodes.ts      # Deno 2; the flags are the shm files
```

For a runtime Weave does not start itself, ship the compiled JavaScript and
point the manifest's `path` at that file instead.

## Testing

```bash
node --test tests/worker.test.mjs     # 11 tests, no npm install
```

The suite starts `examples/gain/nodes.ts` as Weave does and speaks the protocol
to it — `hello`, `describe`, `compute`, `migrate`, `facts`, `structure`, an
unknown op, `bye` — and checks the builders and the frame codec directly.

```bash
weave-dev check examples/gain      # the manifest, the declaration and the source
weave-dev conform examples/gain    # the example compute, in the harness
```

`check` also runs `tsc` when it is installed, and the rules a node file breaks
most often are `WL530` (`node --check` fails) and `WL531` (node code writes
`process.stdout`, which is the protocol).

## Licence

AGPL-3.0-only. See the repository's `LICENSE`.

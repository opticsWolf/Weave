// __KIND__: a node kind to start from.
//
// Scaffolded by `weave-dev scaffold ts`. Weave runs this file as
// `node src/nodes.ts` (Node 23.6 or later; no build step). Change
// `compute`, then `weave-dev check .` and `weave-dev conform .`.
//
// `./weave_node.ts` is `@opticswolf/weave-node` vendored into the set, so the
// builders below are the SDK's: `port(...)` gives a `PortDecl`, `float(...)`
// a `ControlDecl`, and `serve` runs them over the weave-node 1.3 protocol.

import { defineNode, float, port, serve } from "./weave_node.ts";

const gain = defineNode({
  kind: "__KIND__",
  meta: { name: "__KIND__", class: "Custom", description: "Multiplies its input by a gain." },
  inputs: [port("x", "float", "The value to scale")],
  outputs: [port("y", "float", "x times the gain")],
  controls: [
    float("k", {
      label: "Gain",
      role: "INTERNAL",
      default: 2,
      minimum: -100,
      maximum: 100,
      step: 0.5,
      decimals: 3,
    }),
  ],
  examples: [{ inputs: { x: 3 }, params: { k: 2 }, outputs: { y: 6 } }],
  compute(inputs, ctx) {
    const x = Number(inputs.x ?? 0);
    const k = Number(ctx.params.k ?? 2);
    return { y: x * k };
  },
});

serve(gain);

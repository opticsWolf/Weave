// __KIND__: a node kind to start from.
//
// Scaffolded by `weave-dev scaffold ts`. Weave runs this file as
// `node src/nodes.ts` (Node 23.6 or later; no build step). Change
// `compute`, then `weave-dev check .` and `weave-dev conform .`.

import { defineNode, serve } from "./weave_node.ts";

const gain = defineNode({
  kind: "__KIND__",
  meta: { name: "__KIND__", class: "Custom", description: "Multiplies its input by a gain." },
  inputs: [{ name: "x", datatype: "float", description: "The value to scale" }],
  outputs: [{ name: "y", datatype: "float", description: "x times the gain" }],
  controls: [
    { kind: "float", name: "k", label: "Gain", role: "INTERNAL", datatype: "float", persisted: true,
      default: 2.0, minimum: -100.0, maximum: 100.0, step: 0.5, decimals: 3 },
  ],
  examples: [{ inputs: { x: 3.0 }, params: { k: 2.0 }, outputs: { y: 6.0 } }],
  compute(inputs, ctx) {
    const x = Number(inputs.x ?? 0);
    const k = Number(ctx.params.k ?? 2.0);
    return { y: x * k };
  },
});

serve(gain);

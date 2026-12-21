// Gain: one node kind, served by the TypeScript SDK.
//
//   node nodes.ts                    # weave-node 2.0 over stdin/stdout
//   weave-dev check .                # the manifest, the declaration and this file
//   weave-dev conform .              # its example, in the harness
//
// Weave runs a `process` component as `node <path>`, so this file is both the
// declaration and the kernel. Node 23.6 or later runs `.ts` by stripping the
// types; there is no build step, no `npm install` and no dependency.

import { defineNode, display, float, port, serve } from "../../src/index.ts";

const gain = defineNode({
  kind: "Gain",
  meta: {
    title: "Gain",
    class: "Custom",
    description: "Multiplies its input by a gain.",
  },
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
    display("status", { label: "Last run" }),
  ],
  examples: [{ inputs: { x: 3 }, params: { k: 2 }, outputs: { y: 6 } }],
  compute(inputs, ctx) {
    const x = Number(inputs.x ?? 0);
    const k = Number(ctx.params.k ?? 2);
    ctx.display("status", `y = ${x * k}`);
    return { y: x * k };
  },
});

serve(gain);

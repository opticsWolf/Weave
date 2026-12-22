// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

import { serveService } from "../src/index.ts";

const seen: unknown[] = [];

serveService([], {
  async rpc(method, params, _signal, control) {
    if (method === "silk.wait") return control("craie.slow", params);
    if (method === "silk.null_echo") return control("craie.echo", params);
    if (method === "events") return [...seen];
    return params;
  },
  async event(value) {
    const event = value as { n?: number };
    if (event.n === 1) await new Promise((resolve) => setTimeout(resolve, 150));
    seen.push(event.n);
  },
});

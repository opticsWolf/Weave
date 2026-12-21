// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

import { serveService } from "../src/index.ts";

serveService([], {
  async rpc(method, params, _signal, control) {
    if (method === "silk.wait") return control("craie.slow", params);
    return params;
  },
});

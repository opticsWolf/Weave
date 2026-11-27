// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Child-process entrypoint (`--features process`) for `e2e-phase1-plugin`.

fn main() {
    weave_node::process::serve(&e2e_phase1_plugin::WEAVE_NODES);
}

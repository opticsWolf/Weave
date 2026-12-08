// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! demo-kernels as a child process (`--features process`).
fn main() {
    weave_node::process::serve(&demo_kernels::WEAVE_NODES);
}

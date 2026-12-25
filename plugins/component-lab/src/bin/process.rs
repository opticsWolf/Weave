// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! component-lab as a child process (`--features process`).
fn main() {
    weave_node::process::serve(&component_lab::WEAVE_NODES);
}

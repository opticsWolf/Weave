// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

#[path = "../../../../../plugins/demo-kernels/src/parity.rs"]
mod parity;

weave_node::export!(parity::ParityNode);

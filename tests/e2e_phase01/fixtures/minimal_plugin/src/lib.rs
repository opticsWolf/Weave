// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Minimal standalone Weave plugin crate compiled against `weave-node` 1.1.

use weave_node::prelude::*;

/// Multiplies a scalar input by a gain factor.
#[derive(Default, Node)]
#[node(
    kind = "MinimalGain",
    class = "E2E",
    state_api = 1,
    example = r#"{"inputs": {"x": 3.0}, "params": {"k": 2.0}, "outputs": {"y": 6.0}}"#
)]
pub struct MinimalGain {
    #[input(description = "Input value")]
    x: f64,
    #[param(default = 2.0, min = -100.0, max = 100.0, step = 0.5, decimals = 2, label = "Gain")]
    k: f64,
    #[output(description = "Scaled output")]
    y: f64,
}

impl Compute for MinimalGain {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        self.y = self.x * self.k;
        ctx.status(&format!("y = {}", self.y));
        Ok(())
    }
}

weave_node::export!(MinimalGain);

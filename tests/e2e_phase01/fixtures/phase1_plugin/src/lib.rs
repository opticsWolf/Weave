// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Standalone Phase 1 plugin crate exercising `#[derive(Node)]` parity,
//! `x-<vendor>.<kind>` controls, `DynamicNode` hooks, `Action`, `ui.pulse`,
//! `PermissionTree`, `Display(format=...)`, `stream`, and live `progress`.

use weave_node::json;
use weave_node::prelude::*;

/// Exercises all Phase 1 control kinds, `BIDIRECTIONAL` input, `show_when`,
/// `x-<vendor>.<kind>`, formatted `Display`, `PermissionTree`, and `Progress`.
#[derive(Default, Node)]
#[allow(dead_code)]
#[node(
    kind = "Phase1Controls",
    class = "E2E",
    state_api = 1,
    dynamic = true,
    structure_keys = &["op"],
    resident = true,
    on_finished,
    example = r#"{"inputs": {"gain": 2.0}, "params": {"op": "scale"}, "outputs": {"out": 4.0}}"#
)]
pub struct Phase1Controls {
    #[heading("Inputs & Controls")]
    #[input(default = 1.0, min = 0.0, max = 100.0, label = "Gain")]
    gain: f64,

    #[param(choice = &[("Add", "add"), ("Scale", "scale")], default = "scale", label = "Operation")]
    op: String,

    #[param(default = 0.5, min = 0.0, max = 1.0, kind = "x-acme.custom_slider", show_when = "op == 'scale'", label = "Custom Slider")]
    custom_slider: f64,

    #[param(path(mode = "file", filters = &["*.csv"], history = 8), default = "", label = "Data File")]
    data_path: String,

    #[param(code(language = "rust"), default = "fn kernel() {}", label = "Code")]
    code_src: String,

    #[param(markdown, default = "# Summary", label = "Notes")]
    notes: String,

    #[param(tree(checkable = true), default = json!([]), label = "Feature Tree")]
    features: Json,

    #[param(table(columns = &["key", "val"], editable = true), default = json!([]), label = "Config Table")]
    cfg_table: Json,

    #[param(list(mode = "folder", editable = true), default = json!([]), label = "Watch Dirs")]
    watch_dirs: Json,

    #[param(permission_tree, default = json!([{"path": "/project", "mode": "read"}]), label = "Permissions")]
    permissions: Json,

    #[separator]
    _sep: (),

    #[heading("Live Readouts")]
    #[display(format = "table", columns = &["metric", "value"])]
    table_view: String,

    #[display(format = "plot")]
    plot_view: String,

    #[display(format = "markdown")]
    md_view: String,

    #[display(format = "code", language = "json")]
    code_view: String,

    #[display(format = "diff")]
    diff_view: String,

    #[progress]
    pct: f64,

    #[action(label = "Trigger Pulse", on_click = Self::on_trigger)]
    trigger_btn: (),

    #[output]
    out: f64,

    #[output]
    on_saved: bool,
}

impl Phase1Controls {
    fn on_trigger(&mut self, ui: &mut weave_node::NodeUi) -> Result<(), String> {
        ui.pulse("on_saved", true);
        ui.display("md_view", "**Triggered**");
        Ok(())
    }

    fn on_finished(&mut self, ui: &mut weave_node::NodeUi) -> Result<(), String> {
        ui.display("diff_view", "--- a\n+++ b\n+done\n");
        Ok(())
    }
}

impl weave_node::DynamicNode for Phase1Controls {
    fn facts(&self, values: &weave_node::Inputs) -> Result<Json, String> {
        let op: String = values.param("op", json!("scale"))?;
        Ok(json!({ "op": op }))
    }

    fn structure(&self, facts: &Json) -> Result<Structure, String> {
        let mut shape = Structure::new();
        if facts.get("op").and_then(|v| v.as_str()) == Some("scale") {
            shape = shape.output(Port::new("scaled_extra", "float"));
        }
        Ok(shape)
    }
}

impl Compute for Phase1Controls {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        ctx.progress_labeled(0.25, "initializing");
        ctx.display(
            "table_view",
            Value::Json(json!({"columns": ["metric", "value"], "rows": [["gain", self.gain]]})),
        );
        ctx.display(
            "plot_view",
            Value::Json(json!({"x": [0, 1, 2], "ys": [[0.0, self.gain, self.gain * 2.0]]})),
        );
        ctx.display("md_view", format!("Gain = **{}**", self.gain));
        ctx.display("code_view", json!({"gain": self.gain, "op": self.op}).to_string());
        ctx.stream("out", Value::Float(self.gain));
        self.out = if self.op == "scale" { self.gain * 2.0 } else { self.gain + 1.0 };
        self.on_saved = true;
        ctx.pulse("on_saved");
        ctx.progress_labeled(1.0, "complete");
        Ok(())
    }
}

weave_node::export!(Phase1Controls);

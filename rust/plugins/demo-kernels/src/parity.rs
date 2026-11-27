// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Cross-backend `weave-node 1.3` parity node (`DemoParity`).
//!
//! Kept outside `demo_kernels::WEAVE_NODES` so existing 4-kind tests stay
//! unchanged while fixtures and in-process tests share the exact same Rust
//! implementation via `PARITY_PLUGIN`.

use weave_node::prelude::*;
use weave_node::{json, serde_json, FromValue, Inputs, Kind, NodeUi, Outputs, Plugin};

#[derive(Default, Node)]
#[allow(dead_code)]
#[node(
    kind = "DemoParity",
    class = "Demo",
    description = "Cross-backend weave-node 1.3 parity node.",
    resident = true,
    dynamic = true,
    structure_keys = &["mode"],
    on_finished = "after_compute",
    example = r#"{"params": {"mode": "alpha"}, "outputs": {"on_saved": false, "dyn_out": 0.0}, "action": "save_btn", "on_finished": true}"#,
)]
struct ParitySpec {
    #[param(choices = &[("Alpha", "alpha"), ("Beta", "beta")])]
    mode: String,

    #[param(permission_tree)]
    perms: Json,

    #[dynamic]
    #[display(format = "plot", label = "Plot")]
    plot_out: (),

    #[display(format = "table", columns = &["Key", "Val"], label = "Table")]
    table_out: (),

    #[display(format = "markdown", label = "Markdown")]
    md_out: (),

    #[display(format = "code", language = "rust", label = "Code")]
    code_out: (),

    #[display(format = "diff", language = "rust", label = "Diff")]
    diff_out: (),

    #[display(label = "Status")]
    status: (),

    #[action(label = "Pulse Save", on_click = "on_save")]
    save_btn: (),

    #[output(datatype = "exec")]
    on_saved: bool,

    #[output]
    summary: Json,
}

impl ParitySpec {
    fn on_save(&mut self, _ui: &mut NodeUi) {}
    fn after_compute(&mut self, _ui: &mut NodeUi) {}
}

impl Compute for ParitySpec {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        Ok(())
    }
}

impl DynamicNode for ParitySpec {
    fn structure(&self, facts: &Json) -> Result<Structure, String> {
        let mode = facts.get("mode").and_then(Json::as_str).unwrap_or("alpha");
        match mode {
            "alpha" => Ok(Structure::new()
                .input(Port::new("dyn_in", "float"))
                .output(Port::new("dyn_out", "float"))
                .control(Control::float("scale", 2.0))),
            "beta" => Ok(Structure::new()
                .input(Port::new("dyn_in", "ndarray"))
                .output(Port::new("dyn_out", "ndarray"))
                .control(Control::int("bias", 10))),
            other => Err(format!("unknown parity mode {other:?}")),
        }
    }
}

/// Cross-backend `1.3` parity node exercising dynamic `structure()`, `Action`
/// (`on_action`), `pulse()`, all 5 `Display(format=...)` variants, and `PermissionTree`.
#[derive(Default)]
pub struct ParityNode {
    inner: ParitySpec,
    dyn_in: Value,
    dyn_out: Value,
    scale: f64,
    bias: i64,
    calls: usize,
}

impl Compute for ParityNode {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        if self.calls == 0 {
            if let Some(s) = ctx.state() {
                if let Ok(j) = serde_json::from_str::<Json>(s) {
                    if let Some(c) = j.get("calls").and_then(Json::as_u64) {
                        self.calls = c as usize;
                    }
                }
            }
        }
        self.calls += 1;

        match self.inner.mode.as_str() {
            "alpha" => {
                let x = match &self.dyn_in {
                    Value::None => 0.0,
                    v => f64::from_value(v)?,
                };
                self.dyn_out = Value::Float(x * self.scale);
            }
            "beta" => {
                let arr = match &self.dyn_in {
                    Value::None => Array::vector(vec![0.0]),
                    v => Array::from_value(v)?,
                };
                let y: Vec<f64> = arr.to_f64().into_iter().map(|v| v + self.bias as f64).collect();
                self.dyn_out = Value::Array(Array::from_vec(y, arr.shape().to_vec()).map_err(|e| e.0)?);
            }
            other => return Err(format!("unknown parity mode {other:?}")),
        }

        ctx.display(
            "plot_out",
            json!({"x": [0.0, 1.0, 2.0], "ys": [[1.0, 2.0, 3.0]]}),
        );
        ctx.display(
            "table_out",
            json!({
                "columns": ["Key", "Val"],
                "rows": [["mode", self.inner.mode], ["calls", self.calls]]
            }),
        );
        ctx.display("md_out", format!("### Mode: {}", self.inner.mode));
        ctx.display(
            "code_out",
            format!("fn mode() -> &'static str {{ {:?} }}", self.inner.mode),
        );
        ctx.display("diff_out", "--- a/mode\n+++ b/mode\n-alpha\n+beta\n");
        ctx.display("perms", json!({"roots": ["/project"], "ceiling": null}));
        ctx.stream(
            "summary",
            json!({"mode": self.inner.mode, "calls": self.calls}),
        );
        ctx.pulse("on_saved");

        self.inner.on_saved = false;
        self.inner.summary = json!({
            "mode": self.inner.mode,
            "scale": self.scale,
            "bias": self.bias,
            "calls": self.calls,
            "perms": self.inner.perms,
        });
        ctx.set_state(json!({"calls": self.calls}).to_string());
        Ok(())
    }
}

impl Node for ParityNode {
    const KIND: &'static str = ParitySpec::KIND;
    const STATE_API: u32 = ParitySpec::STATE_API;
    const RESIDENT: bool = true;
    const DYNAMIC: bool = true;
    const WANTS_FINISHED: bool = true;

    fn is_resident() -> bool {
        true
    }
    fn is_dynamic() -> bool {
        true
    }
    fn wants_finished() -> bool {
        true
    }
    fn structure_keys() -> &'static [&'static str] {
        ParitySpec::structure_keys()
    }
    fn declaration() -> Json {
        ParitySpec::declaration()
    }
    fn read(inputs: &Inputs) -> Result<Self, String> {
        let inner = ParitySpec::read(inputs)?;
        let dyn_in = inputs.get("dyn_in").clone();
        let scale = inputs.param("scale", json!(2.0))?;
        let bias = inputs.param("bias", json!(10))?;
        Ok(ParityNode {
            inner,
            dyn_in,
            dyn_out: Value::None,
            scale,
            bias,
            calls: 0,
        })
    }
    fn apply_inputs(&mut self, inputs: &Inputs) -> Result<(), String> {
        self.inner.apply_inputs(inputs)?;
        self.dyn_in = inputs.get("dyn_in").clone();
        self.scale = inputs.param("scale", json!(2.0))?;
        self.bias = inputs.param("bias", json!(10))?;
        Ok(())
    }
    fn apply_hook_inputs(&mut self, inputs: &Inputs) -> Result<(), String> {
        self.inner.apply_hook_inputs(inputs)?;
        self.scale = inputs.param("scale", json!(2.0))?;
        self.bias = inputs.param("bias", json!(10))?;
        Ok(())
    }
    fn write(mut self, outputs: &mut Outputs) {
        self.write_outputs(outputs);
    }
    fn write_outputs(&mut self, outputs: &mut Outputs) {
        self.inner.write_outputs(outputs);
        outputs.set("dyn_out", std::mem::take(&mut self.dyn_out));
    }
    fn migrate(from_api: u32, state: &str) -> Result<String, String> {
        ParitySpec::migrate(from_api, state)
    }
    fn facts(inputs: &Inputs, state: Option<&str>) -> Result<Json, String> {
        <ParitySpec as Node>::facts(inputs, state)
    }
    fn structure(facts: &Json, state: Option<&str>) -> Result<Structure, String> {
        <ParitySpec as Node>::structure(facts, state)
    }
    fn on_action(&mut self, action: &str, ui: &mut NodeUi) -> Result<(), String> {
        if action == "save_btn" {
            ui.display("md_out", "**Saved**");
            ui.label("save_btn", "Saved!");
            ui.pulse("on_saved", true);
            ui.set_state(json!({"calls": self.calls, "saved": true}).to_string());
            return Ok(());
        }
        Err(format!("unknown action {action:?}"))
    }
    fn on_finished(&mut self, ui: &mut NodeUi) -> Result<(), String> {
        ui.display("status", format!("finished:{}", self.calls));
        ui.set_state(json!({"calls": self.calls}).to_string());
        Ok(())
    }
}

/// Static plugin table exposing `DemoParity` for compiled-in (`InProcessBackend`) tests.
pub static PARITY_PLUGIN: Plugin = Plugin {
    name: env!("CARGO_PKG_NAME"),
    version: env!("CARGO_PKG_VERSION"),
    kinds: &[Kind {
        ..weave_node::kind::<ParityNode>()
    }],
};

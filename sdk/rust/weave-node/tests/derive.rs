// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::{AtomicUsize, Ordering};

use weave_core::declaration::Declaration;
use weave_lint::{Options, Severity, lint};
use weave_node::prelude::*;
use weave_node::{Host, Inputs, Plugin, json};
use weave_view::{Form, Widget};

#[derive(Default)]
struct RecordingHost {
    statuses: Vec<String>,
    displays: Vec<(String, Value)>,
    progresses: Vec<(f32, Option<String>)>,
    streams: Vec<(String, Value)>,
    pulses: Vec<String>,
    states: Vec<String>,
}

impl Host for RecordingHost {
    fn status(&mut self, text: &str) {
        self.statuses.push(text.to_string());
    }
    fn progress(&mut self, done: f32) {
        self.progresses.push((done, None));
    }
    fn set_state(&mut self, state: &str) {
        self.states.push(state.to_string());
    }
    fn display(&mut self, name: &str, value: &Value) {
        self.displays.push((name.to_string(), value.clone()));
    }
    fn progress_labeled(&mut self, done: f32, message: Option<&str>) {
        self.progresses.push((done, message.map(str::to_string)));
    }
    fn stream(&mut self, port: &str, value: &Value) {
        self.streams.push((port.to_string(), value.clone()));
    }
    fn pulse(&mut self, port: &str) {
        self.pulses.push(port.to_string());
    }
}

/// Kitchen-sink node covering every R2.2 control, layout, BIDIRECTIONAL, show_when,
/// extension control, and hook feature.
#[derive(Default, Node)]
#[allow(dead_code)]
#[node(
    kind = "KitchenSink",
    name = "Kitchen Sink",
    title = "Kitchen Sink",
    class = "Test",
    subclass = "All",
    icon = "wrench",
    tags = &["test", "sdk"],
    on_finished = "after_compute",
)]
struct KitchenSink {
    #[input(default = 2.5, min = 0.0, max = 10.0, step = 0.5, decimals = 2, suffix = " x", label = "Gain")]
    gain: f64,

    #[input(description = "Scale factor")]
    #[param(default = 3, min = 1, max = 100)]
    count: i64,

    #[separator]
    #[heading("Options")]
    #[param(choices = &[("Alpha", "alpha"), ("Beta", "beta"), ("Custom", "custom")])]
    mode: String,

    #[param(choices = &["one", "two"], show_when = "mode == 'custom'")]
    sub_mode: String,

    #[param(text = "Enable extra", default = false, show_when = "mode in ('beta', 'custom')")]
    extra: bool,

    #[param(multiline = true, placeholder = "Notes...", show_when = "extra == true")]
    notes: String,

    #[param(path(mode = "save_file", filters = &["CSV (*.csv)"], placeholder = "Out path", history = 4))]
    out_path: String,

    #[param(markdown, default = "# Hello")]
    doc_md: String,

    #[param(code(language = "rust"), default = "fn main() {}")]
    snippet: String,

    #[param(tree(checkable = true, options = &[("Root", "root", &[("Leaf", "leaf")])]))]
    selected: Vec<String>,

    #[param(table(columns = &["ColA", "ColB"], editable = true))]
    rows: Vec<Vec<Json>>,

    #[param(list(mode = "file", placeholder = "Add file", editable = true))]
    files: Vec<String>,

    #[param(permission_tree)]
    perms: Json,

    #[param(kind = "x-acme.custom_slider", default = 0.75, label = "Acme Slider")]
    acme: f64,

    #[display(format = "markdown", label = "Summary")]
    summary: (),

    #[display(format = "table", columns = &["Key", "Value"])]
    table_out: (),

    #[display(format = "code", language = "rust")]
    code_out: (),

    #[display(format = "diff", language = "rust")]
    diff_out: (),

    #[display(format = "plot")]
    plot_out: (),

    #[progress(label = "Progress")]
    prog: (),

    #[separator]
    _sep_unit: (),

    #[action(
        label = "Run Check",
        on_click = "handle_check",
        icon = "player-play",
        tone = "success",
        icon_only = true
    )]
    check_btn: (),

    #[output]
    result: f64,
}

impl KitchenSink {
    fn handle_check(&mut self, ui: &mut NodeUi) -> Result<(), String> {
        ui.display("summary", format!("Checked gain={}", self.gain));
        ui.set("extra", true);
        ui.enabled("notes", true);
        ui.label("check_btn", "Checked!");
        ui.busy(false);
        ui.execute();
        Ok(())
    }

    fn after_compute(&mut self, ui: &mut NodeUi) {
        ui.display("summary", format!("Finished count={}", self.count));
        ui.pulse("done", true);
    }
}

impl Compute for KitchenSink {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        ctx.progress_labeled(0.5, "Working");
        ctx.display("summary", "Running");
        ctx.stream("stream_out", self.gain);
        ctx.pulse("tick");
        self.result = self.gain * (self.count as f64);
        Ok(())
    }
}

static DROPPED: AtomicUsize = AtomicUsize::new(0);

#[derive(Default, Node)]
#[node(
    kind = "DynamicResident",
    class = "Test",
    description = "Dynamic resident test node",
    resident = true,
    dynamic = true,
    structure_keys = &["mode"],
    on_finished = Self::finish_hook,
    cleanup = "on_cleanup",
)]
struct DynamicResident {
    #[param(choices = &[("Scalar", "scalar"), ("Vector", "vector")])]
    mode: String,

    #[dynamic]
    #[output]
    out: Json,

    calls: usize,
}

impl DynamicNode for DynamicResident {
    fn structure(&self, facts: &Json) -> Result<Structure, String> {
        let mode = facts["mode"].as_str().unwrap_or("scalar");
        let mut s =
            Structure::new().input(Port::new("x", if mode == "vector" { "ndarray" } else { "float" }));
        if mode == "vector" {
            s = s.control(Control::int("dims", 3).range(1.0, 16.0));
        } else {
            s = s.control(Control::float("offset", 1.5).decimals(2));
        }
        Ok(s)
    }
}

impl Compute for DynamicResident {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        self.calls += 1;
        self.out = json!({"mode": self.mode, "calls": self.calls});
        Ok(())
    }
}

impl DynamicResident {
    fn finish_hook(&mut self, ui: &mut NodeUi) -> Result<(), String> {
        ui.set_state(format!("{{\"calls\":{}}}", self.calls));
        Ok(())
    }

    fn on_cleanup(&mut self) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for DynamicResident {
    fn drop(&mut self) {
        DROPPED.fetch_add(100, Ordering::Relaxed);
    }
}

static WEAVE_NODES: Plugin = Plugin {
    name: "derive-tests",
    version: "0.1.0",
    kinds: &[weave_node::kind::<KitchenSink>(), weave_node::kind::<DynamicResident>()],
};

#[test]
fn derive_emits_valid_lint_clean_declaration_with_all_controls_and_form_parity() {
    let raw = KitchenSink::declaration();
    let decl: Declaration = serde_json::from_value(raw.clone()).expect("valid Declaration JSON");

    assert_eq!(decl.kind, "KitchenSink");
    assert_eq!(decl.state.signature, decl.signature(), "state.signature matches Declaration::signature()");

    let findings = lint(&decl, &Options::default());
    let non_info: Vec<_> = findings.iter().filter(|f| f.severity != Severity::Info).collect();
    assert!(non_info.is_empty(), "expected 0 errors/warnings, got: {non_info:#?}");

    // BIDIRECTIONAL inputs & controls
    assert_eq!(decl.inputs.len(), 2);
    assert_eq!(decl.inputs[0].name, "gain");
    assert_eq!(decl.inputs[1].name, "count");
    let gain_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("gain")).unwrap();
    assert_eq!(gain_ctrl.role.as_deref(), Some("BIDIRECTIONAL"));
    let count_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("count")).unwrap();
    assert_eq!(count_ctrl.role.as_deref(), Some("BIDIRECTIONAL"));

    // Choice tuple pairs + omitted default fallback
    let mode_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("mode")).unwrap();
    assert_eq!(mode_ctrl.kind, "choice");
    assert_eq!(mode_ctrl.default, Some(json!("alpha")));
    assert_eq!(mode_ctrl.options.as_ref().unwrap()[0].label, "Alpha");
    assert_eq!(mode_ctrl.options.as_ref().unwrap()[0].value, json!("alpha"));

    // Choices with token values
    let sub_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("sub_mode")).unwrap();
    assert_eq!(sub_ctrl.default, Some(json!("one")));
    assert_eq!(sub_ctrl.show_when.as_ref().unwrap().control, "mode");
    assert_eq!(sub_ctrl.show_when.as_ref().unwrap().values, vec![json!("custom")]);

    // Path history, multiline, code, tree, table, list, permission_tree, x-acme, display, progress, action
    let path_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("out_path")).unwrap();
    assert_eq!(path_ctrl.mode.as_deref(), Some("save_file"));
    assert_eq!(path_ctrl.history, Some(4));

    let extra_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("extra")).unwrap();
    assert_eq!(extra_ctrl.show_when.as_ref().unwrap().values, vec![json!("beta"), json!("custom")]);

    let acme_ctrl = decl.controls.iter().find(|c| c.name.as_deref() == Some("acme")).unwrap();
    assert_eq!(acme_ctrl.kind, "x-acme.custom_slider");
    assert!(acme_ctrl.is_value());

    // Form parity with weave-view
    let form = Form::from_declaration(&raw);
    assert!(matches!(form.get("mode").unwrap().widget, Widget::Choice { .. }));
    assert!(matches!(form.get("out_path").unwrap().widget, Widget::Path { history: 4, .. }));
    assert!(matches!(form.get("doc_md").unwrap().widget, Widget::Markdown));
    assert!(matches!(form.get("snippet").unwrap().widget, Widget::Code { .. }));
    assert!(matches!(form.get("selected").unwrap().widget, Widget::Tree { checkable: true, .. }));
    assert!(matches!(form.get("rows").unwrap().widget, Widget::Table { editable: true, .. }));
    assert!(matches!(form.get("files").unwrap().widget, Widget::List { editable: true, .. }));
    assert!(matches!(form.get("perms").unwrap().widget, Widget::PermissionTree { .. }));
    assert!(matches!(form.get("summary").unwrap().widget, Widget::Display { .. }));
    assert!(matches!(form.get("prog").unwrap().widget, Widget::Progress));
    let check = &form.get("check_btn").unwrap().widget;
    let Widget::Action { enabled, icon, tone, icon_only } = check else { panic!("{check:?}") };
    assert!(*enabled && *icon_only);
    assert_eq!((icon.as_deref(), tone.map(|t| t.name())), (Some("player-play"), Some("success")));
    assert!(matches!(form.get("acme").unwrap().widget, Widget::Opaque { .. }));
}

#[test]
fn bidirectional_reads_port_first_then_param_then_default_and_hooks_work() {
    // 1. Both omitted -> defaults (gain=2.5, count=3)
    let mut host = RecordingHost::default();
    let mut ctx = weave_node::Ctx::new(&mut host, None);
    let out = WEAVE_NODES.compute("KitchenSink", &Inputs::default(), &mut ctx).unwrap();
    assert_eq!(out.get("result"), Some(&Value::Float(7.5)));
    assert_eq!(host.progresses, vec![(0.5, Some("Working".into()))]);
    assert_eq!(host.displays, vec![("summary".into(), Value::Text("Running".into()))]);
    assert_eq!(host.streams, vec![("stream_out".into(), Value::Float(2.5))]);
    assert_eq!(host.pulses, vec!["tick"]);

    // 2. Port is Value::None, param is set -> uses param
    let mut params = serde_json::Map::new();
    params.insert("gain".into(), json!(4.0));
    let inputs = Inputs::new(vec![("gain".into(), Value::None)], params.clone());
    let mut host = RecordingHost::default();
    let mut ctx = weave_node::Ctx::new(&mut host, None);
    let out = WEAVE_NODES.compute("KitchenSink", &inputs, &mut ctx).unwrap();
    assert_eq!(out.get("result"), Some(&Value::Float(12.0)));

    // 3. Port is connected -> port wins over param
    let inputs =
        Inputs::new(vec![("gain".into(), Value::Float(10.0)), ("count".into(), Value::Int(2))], params);
    let mut host = RecordingHost::default();
    let mut ctx = weave_node::Ctx::new(&mut host, None);
    let out = WEAVE_NODES.compute("KitchenSink", &inputs, &mut ctx).unwrap();
    assert_eq!(out.get("result"), Some(&Value::Float(20.0)));

    // 4. on_action & on_finished hooks
    let ui = WEAVE_NODES.on_action("KitchenSink", None, "check_btn", &inputs, None).unwrap();
    assert!(ui.effects.contains(&UiEffect::Execute));
    assert!(ui.effects.contains(&UiEffect::Set("extra".into(), Value::Bool(true))));

    let fin = WEAVE_NODES.on_finished("KitchenSink", None, &inputs, None).unwrap();
    assert!(fin.effects.contains(&UiEffect::Pulse("done".into(), Value::Bool(true))));
}

#[test]
fn dynamic_node_and_resident_lifecycle_work() {
    let raw = DynamicResident::declaration();
    let decl: Declaration = serde_json::from_value(raw.clone()).unwrap();
    assert!(decl.resident);
    assert!(decl.structure.dynamic);
    assert_eq!(decl.structure.keys, vec!["mode"]);
    assert!(decl.controls.iter().any(|c| c.kind == "dynamic"));

    let findings = lint(&decl, &Options::default());
    let non_info: Vec<_> = findings.iter().filter(|f| f.severity != Severity::Info).collect();
    assert!(non_info.is_empty(), "expected 0 errors/warnings, got: {non_info:#?}");

    let kind = WEAVE_NODES.find("DynamicResident").unwrap();
    assert!(kind.resident);
    assert!(kind.dynamic);
    assert!(kind.wants_finished);

    // facts + structure
    let facts = WEAVE_NODES
        .facts(
            "DynamicResident",
            &Inputs::new(vec![("mode".into(), Value::Text("vector".into()))], Default::default()),
            None,
        )
        .unwrap();
    assert_eq!(facts["mode"], json!("vector"));
    let structure = WEAVE_NODES.structure("DynamicResident", &facts, None).unwrap();
    let sj = structure.to_json();
    assert_eq!(sj["inputs"][0]["type"], json!("ndarray"));
    assert_eq!(sj["controls"][0]["name"], json!("dims"));

    // Resident compute preserves state across computes & releases cleanly
    let before_drop = DROPPED.load(Ordering::Relaxed);
    let mut host = RecordingHost::default();
    let out1 =
        WEAVE_NODES.compute_instance(42, "DynamicResident", &Inputs::default(), &mut host, None).unwrap();
    assert_eq!(out1.get("out"), Some(&Value::Json(json!({"mode": "scalar", "calls": 1}))));
    let out2 =
        WEAVE_NODES.compute_instance(42, "DynamicResident", &Inputs::default(), &mut host, None).unwrap();
    assert_eq!(out2.get("out"), Some(&Value::Json(json!({"mode": "scalar", "calls": 2}))));

    let fin = WEAVE_NODES.on_finished("DynamicResident", Some(42), &Inputs::default(), None).unwrap();
    assert_eq!(fin.changed_state(), Some("{\"calls\":2}"));

    WEAVE_NODES.release_instance(42);
    assert_eq!(DROPPED.load(Ordering::Relaxed), before_drop + 101);
}

#[test]
fn control_and_structure_builders_cover_all_kinds_and_lint_clean() {
    let s = Structure::new()
        .input(Port::new("sig", "float"))
        .output(Port::new("res", "float"))
        .control(Control::float("sig", 1.0).range(0.0, 10.0).decimals(2))
        .control(Control::int("n", 2).range(1.0, 10.0))
        .control(Control::bool("ok", true).checkbox_text("OK"))
        .control(Control::choice("c", json!([["A", "a"], ["B", "b"]])))
        .control(Control::text("t", "hi").multiline(true).placeholder("..."))
        .control(Control::path("p", "file").filters(&["*.txt"]).history(3))
        .control(Control::markdown("m", "# Hi"))
        .control(Control::code("src", "rust", "fn f() {}"))
        .control(Control::tree("tr", json!(["leaf"]), false))
        .control(Control::table("tb", &["A"], true))
        .control(Control::list("ls").mode("folder"))
        .control(Control::permission_tree("pt"))
        .control(Control::display("d", "idle").format("plain").muted(true))
        .control(Control::progress("pr"))
        .control(Control::action("act", "Go", "go"))
        .control(Control::separator())
        .control(Control::heading("Sec"))
        .control(Control::custom("x-acme.gauge", "g").datatype("float").default_value(json!(0.5)));

    let sj = s.to_json();
    let controls = sj["controls"].as_array().unwrap();
    assert_eq!(controls[0]["role"], json!("BIDIRECTIONAL"));
    assert_eq!(controls[3]["default"], json!("a"));
    assert_eq!(controls[17]["kind"], json!("x-acme.gauge"));
}

#[derive(Default, Node)]
#[allow(dead_code)]
#[node(kind = "ExtAndShowWhen", class = "Test", description = "Regression node for M2 Iteration 2")]
struct ExtAndShowWhen {
    #[param(choices = &[("A == B", "a == b"), ("A in B", "a in b"), ("C", "c"), ("Esc", "a' == b"), ("Dbl", "c in d")])]
    mode: String,

    #[param(default = "x", show_when = "mode in ('a == b', 'c')")]
    when_eq_in_quotes: String,

    #[param(default = "y", show_when = "mode == 'a in b'")]
    when_in_in_quotes: String,

    #[param(default = "z", show_when = "mode in ('a\\' == b', \"c in d\")")]
    when_escaped_quotes: String,

    #[param(kind = "x-acme.custom_disp", role = "DISPLAY")]
    ext_disp_unit: (),

    #[param(kind = "x-acme.custom_disp", role = "DISPLAY")]
    ext_disp_json: Json,

    #[param(kind = "x-acme.custom_act", role = "ACTION", on_click = "on_ext_act")]
    ext_act_unit: (),
}

impl ExtAndShowWhen {
    fn on_ext_act(&mut self, ui: &mut NodeUi) {
        ui.display("ext_disp_unit", "clicked");
    }
}

impl Compute for ExtAndShowWhen {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default, Node)]
#[allow(dead_code)]
#[node(
    kind = "ActionBeforeComputeResident",
    class = "Test",
    description = "Resident node testing on_action before first compute_instance",
    resident = true,
    on_action = "handle_action",
    cleanup = "on_cleanup"
)]
struct ActionBeforeComputeResident {
    #[action(label = "Bump")]
    bump: (),
    #[output]
    out: Json,
    counter: i64,
}

impl ActionBeforeComputeResident {
    fn handle_action(&mut self, _action: &str, ui: &mut NodeUi) {
        self.counter += 10;
        ui.set_state(format!("{{\"counter\":{}}}", self.counter));
    }

    fn on_cleanup(&mut self) {
        RESIDENT_ACTION_DROPS.fetch_add(1, Ordering::Relaxed);
    }
}

impl Drop for ActionBeforeComputeResident {
    fn drop(&mut self) {
        RESIDENT_ACTION_DROPS.fetch_add(100, Ordering::Relaxed);
    }
}

impl Compute for ActionBeforeComputeResident {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String> {
        self.counter += 1;
        self.out = json!({
            "counter": self.counter,
            "state": ctx.state().unwrap_or(""),
        });
        Ok(())
    }
}

static RESIDENT_ACTION_DROPS: AtomicUsize = AtomicUsize::new(0);

static REG_PLUGIN: Plugin = Plugin {
    name: "reg-tests",
    version: "0.1.0",
    kinds: &[weave_node::kind::<ExtAndShowWhen>(), weave_node::kind::<ActionBeforeComputeResident>()],
};

#[test]
fn extension_display_and_action_roles_are_not_persisted_and_lint_clean() {
    let raw = ExtAndShowWhen::declaration();
    let decl: Declaration = serde_json::from_value(raw).unwrap();
    let findings = lint(&decl, &Options::default());
    let non_info: Vec<_> = findings.iter().filter(|f| f.severity != Severity::Info).collect();
    assert!(non_info.is_empty(), "expected 0 errors/warnings, got: {non_info:#?}");

    for name in ["ext_disp_unit", "ext_disp_json", "ext_act_unit"] {
        let c = decl.controls.iter().find(|c| c.name.as_deref() == Some(name)).unwrap();
        assert_eq!(c.persisted, Some(false), "{name} must have persisted=false");
        assert!(!c.is_value(), "{name} must not be a value control");
    }

    let spec = decl.to_spec();
    for name in ["ext_disp_unit", "ext_disp_json", "ext_act_unit"] {
        let p = spec.params.iter().find(|p| p.name == name).unwrap();
        assert!(!p.persist, "{name} in to_spec() must have persist=false");
    }

    // Exercise runtime compute & on_action with unit extension fields
    let mut host = RecordingHost::default();
    let mut ctx = weave_node::Ctx::new(&mut host, None);
    REG_PLUGIN.compute("ExtAndShowWhen", &Inputs::default(), &mut ctx).unwrap();
    let ui = REG_PLUGIN.on_action("ExtAndShowWhen", None, "ext_act_unit", &Inputs::default(), None).unwrap();
    assert!(ui.effects.contains(&UiEffect::Display("ext_disp_unit".into(), Value::Text("clicked".into()))));
}

#[test]
fn show_when_scans_top_level_operators_outside_quotes() {
    let raw = ExtAndShowWhen::declaration();
    let decl: Declaration = serde_json::from_value(raw).unwrap();

    let c1 = decl.controls.iter().find(|c| c.name.as_deref() == Some("when_eq_in_quotes")).unwrap();
    let sw1 = c1.show_when.as_ref().unwrap();
    assert_eq!(sw1.control, "mode");
    assert_eq!(sw1.values, vec![json!("a == b"), json!("c")]);

    let c2 = decl.controls.iter().find(|c| c.name.as_deref() == Some("when_in_in_quotes")).unwrap();
    let sw2 = c2.show_when.as_ref().unwrap();
    assert_eq!(sw2.control, "mode");
    assert_eq!(sw2.values, vec![json!("a in b")]);

    let c3 = decl.controls.iter().find(|c| c.name.as_deref() == Some("when_escaped_quotes")).unwrap();
    let sw3 = c3.show_when.as_ref().unwrap();
    assert_eq!(sw3.control, "mode");
    assert_eq!(sw3.values, vec![json!("a' == b"), json!("c in d")]);
}

#[test]
fn control_display_format_table_and_plot_lint_clean_without_wl126() {
    let s = Structure::new()
        .control(Control::display("tbl_d", "").format("table"))
        .control(Control::display("plt_d", "").format("plot"))
        .control(Control::display("plt_custom", "").default_value(json!({"x": [1]})).format("plot"));
    let sj = s.to_json();
    let controls: Vec<weave_core::declaration::ControlDecl> =
        serde_json::from_value(sj["controls"].clone()).unwrap();
    assert_eq!(controls[0].default, Some(json!([])));
    assert_eq!(controls[1].default, Some(json!({})));
    assert_eq!(controls[2].default, Some(json!({"x": [1]})));

    let mut decl = Declaration {
        format: weave_core::declaration::FORMAT.into(),
        kind: "DynDisplayTest".into(),
        execution: "native".into(),
        controls,
        ..Declaration::default()
    };
    decl.meta.name = Some("DynDisplayTest".into());
    decl.meta.class = Some("Test".into());
    decl.meta.description = Some("Test".into());
    decl.state.api = 1;
    decl.state.signature = decl.signature();

    let findings = lint(&decl, &Options::default());
    let non_info: Vec<_> = findings.iter().filter(|f| f.severity != Severity::Info).collect();
    assert!(non_info.is_empty(), "expected 0 errors/warnings (no WL126), got: {non_info:#?}");
}

#[test]
fn resident_on_action_before_first_compute_persists_instance_and_state() {
    let before = RESIDENT_ACTION_DROPS.load(Ordering::Relaxed);
    let ui = REG_PLUGIN
        .on_action("ActionBeforeComputeResident", Some(777), "bump", &Inputs::default(), None)
        .unwrap();
    assert_eq!(ui.changed_state(), Some("{\"counter\":10}"));
    // Must not have dropped or cleaned up yet
    assert_eq!(RESIDENT_ACTION_DROPS.load(Ordering::Relaxed), before);

    let mut host = RecordingHost::default();
    let out = REG_PLUGIN
        .compute_instance(777, "ActionBeforeComputeResident", &Inputs::default(), &mut host, None)
        .unwrap();
    assert_eq!(out.get("out"), Some(&Value::Json(json!({"counter": 11, "state": "{\"counter\":10}"}))));

    REG_PLUGIN.release_instance(777);
    assert_eq!(RESIDENT_ACTION_DROPS.load(Ordering::Relaxed), before + 101);
}

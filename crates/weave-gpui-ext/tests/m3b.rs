// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! M3b unit and headless GPUI tests for `weave-gpui-ext`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, App, ElementId, Entity, Render, TestAppContext, VisualTestContext,
    Window, WindowHandle,
};
use serde_json::{json, Value as J};
use weave_gpui_ext::{
    render_opaque_fallback, render_unknown_body_fallback, render_unknown_dock_fallback, BodyCtx, BodyPlace,
    BodyPlacement, BodyRenderer, ControlRenderer, DockCtx, DockExtension, DockSide, ExtensionHost,
    ExtensionRegistry, FieldCtx, NoopHost, OpaqueFallback,
};
use weave_view::form::field;
use weave_view::geometry::RowSize;
use weave_view::{NodeView, ViewError};

#[derive(Default)]
struct RecordingHost {
    params: RefCell<Vec<(String, String, J)>>,
    actions: RefCell<Vec<(String, String)>>,
    calls: RefCell<Vec<(String, J)>>,
    statuses: RefCell<Vec<Option<String>>>,
}

impl ExtensionHost for RecordingHost {
    fn set_param(&self, uid: &str, name: &str, value: J, _cx: &mut App) {
        self.params.borrow_mut().push((uid.to_string(), name.to_string(), value));
    }

    fn press_action(&self, uid: &str, name: &str, _cx: &mut App) {
        self.actions.borrow_mut().push((uid.to_string(), name.to_string()));
    }

    fn call_control(&self, method: &str, params: J, _cx: &mut App) -> Result<J, ViewError> {
        self.calls.borrow_mut().push((method.to_string(), params.clone()));
        Ok(json!({"ok": true, "method": method, "params": params}))
    }

    fn set_status(&self, message: Option<String>, _cx: &mut App) {
        self.statuses.borrow_mut().push(message);
    }
}

struct TestSliderRenderer;

impl ControlRenderer for TestSliderRenderer {
    fn kind(&self) -> &str {
        "x-acme.custom_slider"
    }

    fn row_size(&self, _field: &weave_view::Field) -> RowSize {
        RowSize::Tall
    }

    fn build(&self, ctx: &FieldCtx, _window: &mut Window, _cx: &mut App) -> AnyElement {
        let host = ctx.host();
        let uid = ctx.uid.clone();
        let name = ctx.field.name.clone().unwrap_or_default();
        div()
            .id(ElementId::Name("test-slider-btn".into()))
            .debug_selector(|| "ext:slider:btn".to_string())
            .w(px(120.0))
            .h(px(28.0))
            .child(format!("slider={}", ctx.value()))
            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, cx| {
                host.set_param(&uid, &name, json!(42.5), cx);
                host.press_action(&uid, "apply", cx);
                let _ = host.call_control("acme.ping", json!({"n": 1}), cx);
                host.set_status(Some("updated".into()), cx);
            })
            .into_any_element()
    }
}

struct TestBodyRenderer;

impl BodyRenderer for TestBodyRenderer {
    fn node_kind(&self) -> &str {
        "AcmeNode"
    }

    fn placement(&self) -> BodyPlacement {
        BodyPlacement::BelowForm
    }

    fn preferred_height(&self, _node: &NodeView) -> f64 {
        64.0
    }

    fn build(&self, ctx: &BodyCtx, _window: &mut Window, _cx: &mut App) -> AnyElement {
        div()
            .debug_selector(|| "ext:body:view".to_string())
            .h(px(64.0))
            .child(format!("body:{} zoom={}", ctx.node.title, ctx.zoom()))
            .into_any_element()
    }
}

struct TestDockExtension {
    id: &'static str,
    title: &'static str,
    side: DockSide,
    open: bool,
}

impl DockExtension for TestDockExtension {
    fn id(&self) -> &str {
        self.id
    }

    fn title(&self) -> &str {
        self.title
    }

    fn placement(&self) -> DockSide {
        self.side
    }

    fn default_open(&self) -> bool {
        self.open
    }

    fn build(&self, ctx: &DockCtx, _window: &mut Window, _cx: &mut App) -> AnyElement {
        div()
            .debug_selector(|| format!("ext:dock:{}", ctx.id))
            .child(format!("dock:{}", self.title))
            .into_any_element()
    }
}

type BuildFn = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

struct HarnessView {
    build_fn: BuildFn,
}

impl Render for HarnessView {
    fn render(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        (self.build_fn)(window, cx)
    }
}

fn mount(
    cx: &mut TestAppContext,
    f: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
) -> (Entity<HarnessView>, VisualTestContext) {
    cx.update(gpui_kit::init);
    let win: WindowHandle<HarnessView> = cx.add_window(|_w, _cx| HarnessView { build_fn: Box::new(f) });
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    (view, vcx)
}

#[test]
fn empty_registry_defaults_and_deterministic_registration() {
    let mut reg = ExtensionRegistry::new();
    assert!(!reg.has_control_renderer("x-acme.custom_slider"));
    assert!(!reg.has_body_renderer("AcmeNode"));
    assert!(!reg.has_dock_extension("acme.monitor"));
    assert_eq!(reg.dock_extensions().count(), 0);

    reg.register_control(TestSliderRenderer)
        .register_body(TestBodyRenderer)
        .register_dock(TestDockExtension { id: "z.panel", title: "Z", side: DockSide::Bottom, open: false })
        .register_dock(TestDockExtension { id: "a.panel", title: "A", side: DockSide::Left, open: true });

    assert!(reg.has_control_renderer("x-acme.custom_slider"));
    assert!(reg.has_body_renderer("AcmeNode"));
    assert!(reg.has_dock_extension("a.panel"));
    assert!(reg.has_dock_extension("z.panel"));
    let ids: Vec<&str> = reg.dock_extensions().map(|d| d.id()).collect();
    assert_eq!(ids, ["a.panel", "z.panel"], "BTreeMap preserves deterministic order");
    assert_eq!(reg.body_renderer("AcmeNode").unwrap().placement(), BodyPlacement::BelowForm);
}

#[test]
fn opaque_fallback_handles_null_nested_json_and_utf8_boundaries() {
    let mut reg = ExtensionRegistry::new();
    let null_fb: OpaqueFallback = reg.resolve_control_or_fallback("x-unknown.knob", &J::Null);
    assert!(null_fb.is_read_only());
    assert_eq!(null_fb.kind(), "x-unknown.knob");
    assert_eq!(null_fb.raw_value(), &J::Null);
    assert_eq!(null_fb.summary(), "(x-unknown.knob)");

    // Multi-byte UTF-8 text exceeding SUMMARY_MAX_CHARS must truncate on a char boundary without panicking.
    let long_utf8 = "αβγδεζηθικλμνξοπρστυφχψω".repeat(6);
    let nested = json!({"label": long_utf8, "nested": {"arr": [1, 2, 3], "ok": true}});
    let nested_fb = reg.resolve_control_or_fallback("x-vendor.matrix", &nested);
    assert!(nested_fb.is_read_only());
    assert_eq!(nested_fb.raw_value(), &nested);
    let summary = nested_fb.summary();
    assert!(summary.ends_with('\u{2026}'));
    assert!(summary.chars().count() <= 72);
    assert!(nested_fb.pretty_json().contains("\"nested\""));

    reg.register_control(TestSliderRenderer);
    let reg_fb = reg.resolve_control_or_fallback("x-acme.custom_slider", &json!(1.5));
    assert!(!reg_fb.is_read_only());
}

/// Every edit an extension control makes goes through the host's
/// `set_param`, the shell's one funnel for edits (undo/redo, Reset,
/// Copy/Paste Value and saved sessions all hang off it).
#[gpui_kit::test]
fn set_param_and_set_own_param_route_edits_through_the_host(cx: &mut TestAppContext) {
    let host = Rc::new(RecordingHost::default());
    let host_dyn: Rc<dyn ExtensionHost> = host.clone();
    let f = field(&json!({"kind": "x-acme.custom_slider", "name": "gain", "default": 0.25}));
    let ctx = FieldCtx::new(
        "n7",
        "AcmeNode",
        f,
        BTreeMap::new(),
        None,
        Some(json!(0.25)),
        "inspector",
        1.0,
        host_dyn,
    );
    cx.update(|cx| {
        ctx.set_own_param(json!(0.5), cx);
        ctx.set_param("other", json!("x"), cx);
    });
    assert_eq!(
        &*host.params.borrow(),
        &[
            ("n7".to_string(), "gain".to_string(), json!(0.5)),
            ("n7".to_string(), "other".to_string(), json!("x"))
        ]
    );

    // A field without a name has no parameter of its own to set.
    let host2 = Rc::new(RecordingHost::default());
    let host2_dyn: Rc<dyn ExtensionHost> = host2.clone();
    let unnamed = field(&json!({"kind": "x-acme.banner"}));
    let ctx2 = FieldCtx::new("n8", "AcmeNode", unnamed, BTreeMap::new(), None, None, "node", 1.0, host2_dyn);
    cx.update(|cx| ctx2.set_own_param(json!(1), cx));
    assert!(host2.params.borrow().is_empty());
}

#[gpui_kit::test]
fn custom_control_renderer_dispatches_edits_actions_and_rpc_via_host(cx: &mut TestAppContext) {
    let mut reg = ExtensionRegistry::new();
    reg.register_control(TestSliderRenderer);
    let renderer = reg.control_arc("x-acme.custom_slider").unwrap();
    let host = Rc::new(RecordingHost::default());
    let host_dyn: Rc<dyn ExtensionHost> = host.clone();
    let f = field(&json!({
        "kind": "x-acme.custom_slider",
        "name": "gain",
        "label": "Gain",
        "default": 0.25,
        "step": 0.05,
    }));
    assert_eq!(renderer.row_size(&f), RowSize::Tall);

    let (_view, mut vcx) = mount(cx, move |window, cx| {
        let ctx = FieldCtx::new(
            "n1",
            "AcmeNode",
            f.clone(),
            BTreeMap::new(),
            None,
            Some(json!(0.25)),
            "node",
            1.0,
            Rc::clone(&host_dyn),
        );
        assert_eq!(ctx.value(), &json!(0.25));
        assert_eq!(ctx.default_value(), Some(&json!(0.25)));
        assert_eq!(ctx.schema().and_then(|s| s.get("step")), Some(&json!(0.05)));
        renderer.build(&ctx, window, cx)
    });

    let bounds = vcx.debug_bounds("ext:slider:btn").expect("custom slider rendered");
    vcx.simulate_mouse_down(bounds.center(), gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    vcx.run_until_parked();

    assert_eq!(&*host.params.borrow(), &[("n1".to_string(), "gain".to_string(), json!(42.5))]);
    assert_eq!(&*host.actions.borrow(), &[("n1".to_string(), "apply".to_string())]);
    assert_eq!(&*host.calls.borrow(), &[("acme.ping".to_string(), json!({"n": 1}))]);
    assert_eq!(&*host.statuses.borrow(), &[Some("updated".to_string())]);
}

#[gpui_kit::test]
fn fallback_shells_and_body_and_dock_extensions_render_without_panics(cx: &mut TestAppContext) {
    let mut reg = ExtensionRegistry::new();
    reg.register_body(TestBodyRenderer).register_dock(TestDockExtension {
        id: "acme.monitor",
        title: "Monitor",
        side: DockSide::Right,
        open: true,
    });
    let host: Rc<dyn ExtensionHost> = Rc::new(NoopHost);
    let node = NodeView::from_json(&json!({
        "uid": "n2",
        "kind": "AcmeNode",
        "title": "Acme",
        "progress": 55,
        "displays": {"readout": "ok"},
    }));
    let unknown_node = NodeView::from_json(&json!({
        "uid": "n3",
        "kind": "MissingNode",
        "title": "Missing",
    }));

    let (_view, mut vcx) = mount(cx, move |window, cx| {
        let muted = hsla(0.0, 0.0, 0.6, 1.0);
        let fb_ctrl = render_opaque_fallback(
            "x-unknown.dial",
            &json!({"mode": "auto", "levels": [1, 2]}),
            true,
            muted,
            "field:dial",
        );
        let body_ok = match reg.resolve_body_or_fallback(&node, muted, "body:n2") {
            Ok(b) => b.build(
                &BodyCtx::new(node.clone(), BodyPlace::Canvas { zoom: 1.5 }, Rc::clone(&host)),
                window,
                cx,
            ),
            Err(el) => el,
        };
        let body_fb = render_unknown_body_fallback("MissingNode", &unknown_node, muted, "body:n3");
        let dock_ok = match reg.resolve_dock_or_fallback("acme.monitor", muted, "dock:ok") {
            Ok(d) => d.build(&DockCtx::new("acme.monitor", Rc::clone(&host)), window, cx),
            Err(el) => el,
        };
        let dock_fb = render_unknown_dock_fallback("missing.dock", muted, "dock:missing");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(fb_ctrl)
            .child(body_ok)
            .child(body_fb)
            .child(dock_ok)
            .child(dock_fb)
            .into_any_element()
    });

    assert!(vcx.debug_bounds("field:dial:opaque").is_some());
    assert!(vcx.debug_bounds("ext:body:view").is_some());
    assert!(vcx.debug_bounds("body:n3:body-opaque").is_some());
    assert!(vcx.debug_bounds("ext:dock:acme.monitor").is_some());
    assert!(vcx.debug_bounds("dock:missing:dock-opaque").is_some());
}

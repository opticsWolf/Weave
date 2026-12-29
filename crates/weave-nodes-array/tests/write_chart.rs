// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests for Write Chart: what it saves, and what it refuses.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::json;
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};

fn run(chart: Value, target: &str, extra: &[(&str, Value)]) -> (Result<ValueMap, String>, String) {
    let catalog = weave_nodes_array::catalog();
    let mut kernel = (catalog.get("WriteChart").expect("in the catalog").make)();
    let mut inputs: ValueMap =
        [("chart".to_string(), chart), ("target".to_string(), Value::str(target))].into_iter().collect();
    inputs.extend(extra.iter().map(|(k, v)| ((*k).to_string(), v.clone())));
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["path".into()]);
    let out = kernel.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|o| match o {
        KernelOutput::Map(m) => m,
        other => panic!("{other:?}"),
    });
    let status = ctx.displays().iter().rev().find(|(k, _)| k == "status");
    (out, status.and_then(|(_, v)| v.as_str()).unwrap_or_default().to_string())
}

fn chart() -> Value {
    Value::from_json(
        &json!({"type": "line", "title": "Growth", "series": [{"name": "Y", "y": [1.0, null, 2.0]}]}),
    )
}

#[test]
fn it_saves_svg_and_png_and_replaces_an_old_file() {
    let dir = std::env::temp_dir().join(format!("weave-write-chart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let svg = dir.join("a.svg");
    std::fs::write(&svg, "old").unwrap();
    let small = [("width", Value::Int(300)), ("height", Value::Int(200)), ("colors", Value::str("dark"))];
    let (out, status) = run(chart(), &svg.to_string_lossy(), &small);
    assert_eq!(out.unwrap()["path"], Value::str(svg.to_string_lossy()));
    assert_eq!(status, "Saved a.svg (300 × 200).");
    let text = std::fs::read_to_string(&svg).unwrap();
    assert!(text.starts_with("<svg") && text.contains("width=\"300\""), "{text}");

    let png = dir.join("a.PNG");
    let (out, status) = run(chart(), &png.to_string_lossy(), &small);
    match out {
        Ok(_) => {
            assert_eq!(status, "Saved a.PNG (600 × 400).");
            assert_eq!(&std::fs::read(&png).unwrap()[..4], b"\x89PNG");
        }
        // A machine without fonts.
        Err(e) => assert!(e.contains("No font"), "{e}"),
    }
    let left = std::fs::read_dir(&dir)
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("partial"));
    assert_eq!(left.count(), 0, "no half-written file is left");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn it_says_plainly_what_is_missing() {
    let fails = |chart: Value, target: &str, extra: &[(&str, Value)]| {
        let (out, status) = run(chart, target, extra);
        let why = out.unwrap_err();
        assert_eq!(status, format!("Failed: {why}"));
        why
    };
    assert!(fails(Value::None, "a.svg", &[]).contains("connect a chart"));
    assert!(fails(chart(), " ", &[]).contains("Pick where"));
    assert!(fails(chart(), "a.jpg", &[]).contains(".png or .svg"));
    assert!(fails(Value::Int(3), "a.svg", &[]).contains("not a chart"));
    assert!(
        fails(chart(), "a.svg", &[("width", Value::Int(5))]).contains("Width must be between 100 and 8000")
    );
}

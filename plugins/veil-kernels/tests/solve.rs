// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native Solve against optics with a closed form, its shapes and
//! refusals, and a Veil graph run through the control API with no Python.

use std::sync::Arc;

use serde_json::{json, Value as J};
use veil_kernels::{entries, solve_arrays, FAMILIES};
use weave_control::{native::NativeSession, Control};
use weave_core::kernels::Catalog;
use weave_core::value::Value;

fn konstant(name: &str, n: f64) -> J {
    json!({"name": name, "model": "Konstant", "params": {"n": n, "k": 0.0}})
}

fn structure(films: &[(&str, f64, f64)]) -> J {
    json!({
        "ambient": konstant("Air", 1.0),
        "substrate": konstant("Glass", 1.52),
        "layers": films.iter().map(|(name, n, t)| json!({"material": konstant(name, *n), "thickness": t}))
            .collect::<Vec<_>>(),
    })
}

fn channel(s: &veil_kernels::Solved, name: &str) -> Vec<f64> {
    s.real.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no {name}")).1.clone()
}

#[test]
fn bare_glass_and_a_quarter_wave_coating_reflect_as_fresnel_says() {
    let wl = [450.0, 550.0, 650.0];
    let bare = solve_arrays(&Value::from_json(&structure(&[])), &wl, &[0.0], "front_block", "rt").unwrap();
    let r0 = ((1.0f64 - 1.52) / (1.0 + 1.52)).powi(2);
    for r in channel(&bare, "R_avg") {
        assert!((r - r0).abs() < 1e-12, "{r} vs {r0}");
    }
    // MgF2 (n = 1.38) a quarter wave thick at 550 nm.
    let n1 = 1.38f64;
    let coated = solve_arrays(
        &Value::from_json(&structure(&[("MgF2", n1, 550.0 / (4.0 * n1))])),
        &wl,
        &[0.0],
        "front_block",
        "rt",
    )
    .unwrap();
    let want = ((1.52 - n1 * n1) / (1.52 + n1 * n1)).powi(2);
    let r = channel(&coated, "R_avg");
    assert!((r[1] - want).abs() < 1e-12, "{} vs {want}", r[1]);
    assert!(r[0] > r[1] && r[2] > r[1], "the minimum is at the design wavelength");
    let t = channel(&coated, "T_avg");
    assert!((r[1] + t[1] - 1.0).abs() < 1e-12, "no absorption");
}

#[test]
fn every_family_solves_and_several_angles_add_an_axis() {
    let s = Value::from_json(&structure(&[("TiO2", 2.3, 60.0), ("SiO2", 1.46, 95.0)]));
    let wl: Vec<f64> = (0..41).map(|i| 400.0 + 10.0 * i as f64).collect();
    for family in FAMILIES {
        let out = solve_arrays(&s, &wl, &[0.0, 30.0, 60.0], "coherency_matrix", family).unwrap();
        assert!(!out.real.is_empty() || !out.complex.is_empty(), "{family}");
        let spectra = out.to_value("coherency_matrix", family);
        let Value::Map(m) = &spectra else { panic!() };
        let Value::Map(ch) = &m["channels"] else { panic!() };
        for (name, v) in ch.iter() {
            let a = v.as_array().unwrap();
            assert_eq!(a.shape(), [3, 41], "{family} {name}");
        }
        if family == "amplitudes" {
            assert!(ch.values().any(|v| v.as_array().unwrap().dtype().is_complex()));
        }
    }
    let one = solve_arrays(&s, &wl, &[45.0], "front_block", "rt").unwrap().to_value("front_block", "rt");
    let Value::Map(m) = &one else { panic!() };
    let Value::Map(ch) = &m["channels"] else { panic!() };
    assert_eq!(ch["Rs"].as_array().unwrap().shape(), [41], "one angle squeezes the axis");
}

#[test]
fn refusals_say_what_is_wrong() {
    let s = Value::from_json(&structure(&[("TiO2", 2.3, 60.0)]));
    let wl = [500.0];
    assert!(solve_arrays(&s, &wl, &[0.0], "front_block", "colour")
        .unwrap_err()
        .contains("unknown channel family"));
    assert!(solve_arrays(&s, &wl, &[0.0], "sideways", "rt").unwrap_err().contains("unknown coherence mode"));
    assert!(solve_arrays(&s, &[], &[0.0], "front_block", "rt").unwrap_err().contains("empty"));
    let bad = Value::from_json(&json!({"ambient": konstant("Air", 1.0), "substrate": konstant("Glass", 1.5),
                                       "layers": [{"material": {"name": "X", "model": "Nope", "params": {}}, "thickness": 5.0}]}));
    let e = solve_arrays(&bad, &wl, &[0.0], "front_block", "rt").unwrap_err();
    assert!(e.contains("Nope") || e.contains("model"), "{e}");
    let thick = Value::from_json(&structure(&[("TiO2", 2.3, -1.0)]));
    assert!(solve_arrays(&thick, &wl, &[0.0], "front_block", "rt").unwrap_err().contains(">= 0"));
}

#[test]
fn a_veil_graph_runs_through_the_control_api_with_no_python() {
    let mut catalog = Catalog::builtin();
    for e in entries() {
        catalog.add(e);
    }
    let decls = catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let mut s = NativeSession::new(Arc::new(catalog), decls);
    let mut c = Control::new();
    let mut ok =
        |method: &str, params: J| c.call(&mut s, method, &params).unwrap_or_else(|e| panic!("{method}: {e}"));
    let n1 = 1.38f64;
    let stack = ok(
        "node.add",
        json!({"kind": "weave.core.constant",
                                      "params": {"value": structure(&[("MgF2", n1, 550.0 / (4.0 * n1))])}}),
    )["uid"]
        .clone();
    let grid =
        ok("node.add", json!({"kind": "weave.core.constant", "params": {"value": [500.0, 550.0, 600.0]}}))
            ["uid"]
            .clone();
    let solve =
        ok("node.add", json!({"kind": "veil.solve", "params": {"family": "absorption"}}))["uid"].clone();
    ok(
        "wire.connect",
        json!({"src": stack, "output": "out", "dst": solve, "input": "structure", "check_types": false}),
    );
    ok(
        "wire.connect",
        json!({"src": grid, "output": "out", "dst": solve, "input": "wavelengths", "check_types": false}),
    );
    let evaluated = ok("graph.evaluate", json!({}));
    assert!(evaluated["errors"].as_array().is_none_or(|e| e.is_empty()), "{evaluated}");
    let out = ok("node.request", json!({"uid": solve, "port": "spectra"}));
    let spectra = &out["value"];
    assert_eq!(spectra["family"], "absorption");
    let r = spectra["channels"]["R_avg"].as_array().unwrap();
    let want = ((1.52 - n1 * n1) / (1.52 + n1 * n1)).powi(2);
    assert!((r[1].as_f64().unwrap() - want).abs() < 1e-12, "{r:?}");
    assert_eq!(spectra["channels"]["A_avg"].as_array().unwrap().len(), 3);
}

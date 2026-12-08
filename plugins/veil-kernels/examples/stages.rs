// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Where a native solve's time goes: `cargo run --release --example stages`.
use std::collections::HashMap;
use std::time::Instant;

use navette::structure::{DictProvider, Entry, Layer, LayerType, MaterialProvider, MaterialSpec, Structure};
use serde_json::json;

fn spec(model: &str, p: serde_json::Value) -> MaterialSpec {
    MaterialSpec::new(model, p.as_object().unwrap().clone().into_iter().collect())
}

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let n: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(3201);
    let wl: Vec<f64> = (0..n).map(|i| 400.0 + 400.0 * i as f64 / (n - 1) as f64).collect();
    let mut shelf = HashMap::new();
    shelf.insert("Air".to_string(), Entry::Spec(spec("Konstant", json!({"n": 1.0, "k": 0.0}))));
    shelf.insert("Glass".to_string(), Entry::Spec(spec("Konstant", json!({"n": 1.52, "k": 0.0}))));
    shelf.insert("TiO2".to_string(), Entry::Spec(spec("Cauchy", json!({"A": 2.2, "B": 0.025, "C": 0.001}))));
    shelf.insert(
        "SiO2".to_string(),
        Entry::Spec(spec(
            "Sellmeier",
            json!({"B1": 0.6961663, "C1": 0.0046791,
        "B2": 0.4079426, "C2": 0.0135121, "B3": 0.8974794, "C3": 97.934}),
        )),
    );
    let mut rows = vec![Layer {
        material: "Air".into(),
        thickness: 0.0,
        layer_type: LayerType::Ambient,
        ..Layer::default()
    }];
    for i in 0..24 {
        rows.push(Layer::film(55.0 + i as f64, if i % 2 == 0 { "TiO2" } else { "SiO2" }));
    }
    rows.push(Layer {
        material: "Glass".into(),
        thickness: 0.0,
        layer_type: LayerType::Substrate,
        ..Layer::default()
    });
    let mask = navette::smatrix::solver::rt_request("u").unwrap();
    for round in 0..3 {
        let t = Instant::now();
        let specs = DictProvider::with_grid(shelf.clone(), wl.clone()).unwrap();
        let arrays: HashMap<String, Entry> =
            shelf.keys().map(|k| (k.clone(), Entry::Array(specs.nk(k, &wl).unwrap()))).collect();
        let provider = DictProvider::with_grid(arrays, wl.clone()).unwrap();
        let t_provider = t.elapsed();
        let t = Instant::now();
        let _ = provider.nk("SiO2", &wl).unwrap();
        let t_nk = t.elapsed();
        let stack = Structure::new(rows.clone(), HashMap::new());
        let t = Instant::now();
        let issues = stack.validate(Some(&provider));
        let t_validate = t.elapsed();
        assert!(issues.is_empty());
        let t = Instant::now();
        let (_, sa, _) = stack.solver_inputs(&provider, &wl).unwrap();
        let t_inputs = t.elapsed();
        let t = Instant::now();
        let (_sol, _) = navette::smatrix::solver::solve_arrays(
            &sa.indices,
            &sa.thicknesses,
            &sa.incoherent,
            &sa.rough_types,
            &sa.rough_vals,
            &wl,
            &[0.0],
            false,
            mask,
            0,
        )
        .unwrap();
        let t_solve = t.elapsed();
        println!("round {round}: provider (specs evaluated once) {t_provider:?} nk(SiO2) {t_nk:?} validate {t_validate:?} inputs {t_inputs:?} solve {t_solve:?}");
    }
    println!("rayon threads {}", rayon::current_num_threads());
}

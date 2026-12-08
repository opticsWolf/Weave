// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # veil-kernels: Veil's Solve as a native Weave kernel (manifest P2)
//!
//! Veil's Solve node runs the Navette S-matrix engine over a structure on
//! a wavelength grid. In Python that is `veil.functions.solver.run_solve`:
//! Veil builds `navette` objects from its port dicts, and `navette-py`
//! hands them to the Rust engine. This crate makes the same calls on the
//! pure `navette` crate (no pyo3, no Python objects), so the result is the
//! Python path's, number for number, and a graph runs it with Python and
//! Qt absent:
//!
//! 1. the material shelf (ambient, substrate, then each layer's material,
//!    keyed by name, later duplicates winning) becomes a `DictProvider` of
//!    specs on the solve grid;
//! 2. the rows (ambient and substrate as zero-thickness half-spaces, the
//!    films in deposition order, with Veil's layer properties) become a
//!    `Structure`, which must validate without any issue (Veil's rule);
//! 3. it is expanded to the engine's arrays (each material evaluated once
//!    on the grid, as `navette-py`'s provider snapshot does), and
//!    `solve_arrays` solves them for the observable family's request mask;
//! 4. the channels come back as Weave arrays: `(wavelength,)` for one
//!    angle, `(angle, wavelength)` for several (the engine's squeeze).
//!
//! The kernel is the catalog kind `veil.solve`, class `VeilSolve`; Veil's
//! canvas node calls [`solve`] through `weave_rs.run_kernel` when this
//! crate is compiled in.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use indexmap::IndexMap;
use navette::smatrix::core_engine as req;
use navette::smatrix::solver;
use navette::structure::{
    expand, DictProvider, Entry as Shelf, ExpandOptions, Layer, LayerType, MaterialProvider, MaterialSpec,
    RoughnessType, Structure,
};
use num_complex::Complex64;
use serde_json::json;
use weave_core::array::{self, Array};
use weave_core::declaration::{ControlDecl, Declaration, Meta, OptionDecl, PortDecl, FORMAT};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

/// The catalog kinds this crate provides.
pub const KINDS: &[&str] = &["veil.solve"];

/// Navette's coherence modes, by the names Veil uses.
pub const COHERENCE_MODES: [(&str, i32); 3] =
    [("front_block", 0), ("coherency_matrix", 1), ("fully_coherent", 2)];

/// Veil's observable families (`CHANNEL_FAMILIES`).
pub const FAMILIES: [&str; 6] = ["rt", "absorption", "ellipsometry", "polarization", "phases", "amplitudes"];

/// The request mask of a family, as `veil.functions.solver._request_mask`
/// composes it.
pub fn request_mask(family: &str) -> Result<u64, String> {
    Ok(match family {
        "rt" => solver::rt_request("u")?,
        "absorption" => solver::rt_request("u")? | req::REQ_A_S | req::REQ_A_P | req::REQ_A_AVG,
        "ellipsometry" => solver::ellipsometry_request(false),
        "polarization" => {
            req::REQ_DOP_R
                | req::REQ_DIATT_R
                | req::REQ_S0_R
                | req::REQ_S1_R
                | req::REQ_S2_R
                | req::REQ_S3_R
                | req::REQ_RETARD_R
        }
        "phases" => req::REQ_PHI_RS | req::REQ_PHI_RP | req::REQ_PHI_TS | req::REQ_PHI_TP,
        "amplitudes" => solver::amplitudes_request(),
        other => {
            let mut known = FAMILIES.to_vec();
            known.sort_unstable();
            return Err(format!("unknown channel family {other:?} — expected one of {known:?}"));
        }
    })
}

fn coherence_mode(name: &str) -> Result<i32, String> {
    COHERENCE_MODES.iter().find(|(n, _)| *n == name).map(|(_, m)| *m).ok_or_else(|| {
        let mut known: Vec<&str> = COHERENCE_MODES.iter().map(|(n, _)| *n).collect();
        known.sort_unstable();
        format!("unknown coherence mode {name:?} — expected one of {known:?}")
    })
}

fn map<'a>(v: &'a Value, what: &str) -> Result<&'a IndexMap<String, Value>, String> {
    match v {
        Value::Map(m) => Ok(m),
        _ => Err(format!("{what} is not a dict")),
    }
}

fn number(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Bool(_)) => None,
        Some(v) => v.as_f64(),
        None => None,
    }
}

fn flag(props: &IndexMap<String, Value>, key: &str, default: bool) -> bool {
    match props.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(v) => v.as_f64().map_or(default, |x| x != 0.0),
        None => default,
    }
}

fn float(props: &IndexMap<String, Value>, key: &str, default: f64) -> f64 {
    props.get(key).and_then(Value::as_f64).unwrap_or(default)
}

/// A material dict's name and spec (`validate_material_dict`'s shape).
fn material(v: Option<&Value>, what: &str) -> Result<(String, MaterialSpec), String> {
    let m = v
        .ok_or_else(|| format!("{what} invalid: material is not a dict"))
        .and_then(|v| map(v, "material").map_err(|e| format!("{what} invalid: {e}")))?;
    let name = m.get("name").and_then(Value::as_str).filter(|n| !n.is_empty());
    let model = m.get("model").and_then(Value::as_str);
    let (Some(name), Some(model)) = (name, model) else {
        return Err(format!("{what} invalid: a material needs a 'name' and a 'model'"));
    };
    let params = match m.get("params") {
        Some(p @ Value::Map(_)) => {
            p.to_json().ok_or_else(|| format!("{what}: params hold a value with no data form"))?
        }
        _ => return Err(format!("{what} invalid: material '{name}' needs a dict 'params'")),
    };
    let params: BTreeMap<String, serde_json::Value> = match params {
        serde_json::Value::Object(o) => o.into_iter().collect(),
        _ => unreachable!("a map's JSON is an object"),
    };
    Ok((name.to_string(), MaterialSpec::new(model, params)))
}

fn row(
    name: &str,
    thickness: f64,
    layer_type: LayerType,
    props: Option<&IndexMap<String, Value>>,
) -> Result<Layer, String> {
    let empty = IndexMap::new();
    let p = props.unwrap_or(&empty);
    let rough = p.get("rough_type").and_then(Value::as_f64).unwrap_or(0.0) as i32;
    Ok(Layer {
        material: name.to_string(),
        thickness,
        layer_type,
        coherent: flag(p, "coherent", true),
        optimize: flag(p, "optimize", true),
        needle: flag(p, "needle", true),
        roughness: float(p, "roughness", 0.0),
        rough_type: RoughnessType::try_from_i32(rough)?,
        inhomogen: flag(p, "inhomogen", false),
        inh_delta: float(p, "inh_delta", 0.1),
        ..Layer::default()
    })
}

/// Material specs by name, in the order they first appear.
type Specs = Vec<(String, MaterialSpec)>;

/// The structure dict as Navette rows and the material shelf
/// (`build_structure` and `collect_material_shelf`).
fn rows_and_shelf(structure: &Value) -> Result<(Vec<Layer>, Specs), String> {
    let s = map(structure, "structure")?;
    let ambient = material(s.get("ambient"), "structure 'ambient'")?;
    let substrate = material(s.get("substrate"), "structure 'substrate'")?;
    let layers = match s.get("layers") {
        Some(Value::List(items)) => items.clone(),
        _ => return Err("structure needs a list 'layers'".into()),
    };
    let mut shelf: Specs = vec![ambient.clone(), substrate.clone()];
    let mut rows = vec![row(&ambient.0, 0.0, LayerType::Ambient, None)?];
    for (i, layer) in layers.iter().enumerate() {
        let l = map(layer, "layer").map_err(|e| format!("structure layer {i} invalid: {e}"))?;
        let mat = material(l.get("material"), &format!("structure layer {i} invalid: layer material"))?;
        let thickness = number(l.get("thickness"))
            .ok_or_else(|| format!("structure layer {i} invalid: layer needs a numeric 'thickness' (nm)"))?;
        if thickness < 0.0 {
            return Err(format!("structure layer {i} invalid: layer thickness must be >= 0"));
        }
        if l.get("layer_type").and_then(Value::as_f64).is_some_and(|t| t != 1.0) {
            return Err(format!("structure layer {i}: interior rows must be FILM"));
        }
        rows.push(row(&mat.0, thickness, LayerType::Film, Some(l))?);
        shelf.push(mat);
    }
    rows.push(row(&substrate.0, 0.0, LayerType::Substrate, None)?);
    // Later duplicates win; the order of first appearance is kept.
    let mut seen: Specs = Vec::new();
    for (name, spec) in shelf {
        match seen.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = spec,
            None => seen.push((name, spec)),
        }
    }
    Ok((rows, seen))
}

/// A grid or angle list as `f64`s: an array, a list of numbers, a number.
pub fn floats(v: &Value, what: &str) -> Result<Vec<f64>, String> {
    match v {
        Value::Array(a) if !a.dtype().is_complex() => Ok(a.to_f64()),
        Value::List(items) => items
            .iter()
            .map(|x| x.as_f64().ok_or_else(|| format!("{what} holds {}, not a number", x.kind())))
            .collect(),
        other => {
            other.as_f64().map(|x| vec![x]).ok_or_else(|| format!("{what} is {}, not numbers", other.kind()))
        }
    }
}

/// What a solve made, before it becomes a Value.
#[derive(Clone, Debug)]
pub struct Solved {
    pub wavelengths: Vec<f64>,
    pub angles: Vec<f64>,
    /// `(name, values)` in the engine's order; complex channels as pairs.
    pub real: Vec<(String, Vec<f64>)>,
    pub complex: Vec<(String, Vec<Complex64>)>,
    pub warnings: Vec<String>,
}

/// Solve *structure* (a Veil structure dict) over *wavelengths* × *angles*
/// (degrees), as `run_solve` does.
pub fn solve_arrays(
    structure: &Value,
    wavelengths: &[f64],
    angles: &[f64],
    coherence: &str,
    family: &str,
) -> Result<Solved, String> {
    let mode = coherence_mode(coherence)?;
    let mask = request_mask(family)?;
    if wavelengths.is_empty() {
        return Err("wavelength grid is empty".into());
    }
    let angles: Vec<f64> = if angles.is_empty() { vec![0.0] } else { angles.to_vec() };
    let (rows, shelf) = rows_and_shelf(structure)?;
    // Each material is evaluated once on the grid, as navette-py's
    // provider snapshot does; validation and expansion then read arrays
    // instead of evaluating the spec at every lookup.
    let mut entries: HashMap<String, Shelf> = HashMap::new();
    for (name, spec) in shelf {
        let one = DictProvider::with_grid(
            HashMap::from([(name.clone(), Shelf::Spec(spec))]),
            wavelengths.to_vec(),
        )?;
        entries.insert(name.clone(), Shelf::Array(one.nk(&name, wavelengths)?));
    }
    let provider = DictProvider::with_grid(entries, wavelengths.to_vec())?;
    let stack = Structure::new(rows, HashMap::new());
    let issues = stack.validate(Some(&provider));
    if !issues.is_empty() {
        let text: Vec<String> = issues
            .iter()
            .map(|i| if i.is_error() { i.message.clone() } else { format!("warning: {}", i.message) })
            .collect();
        return Err(format!("structure invalid: {}", text.join("; ")));
    }
    // Validated above, and any issue refused (Veil's rule), so the
    // expansion runs directly rather than validating again inside
    // `solver_inputs` (its dry run is an expansion of its own).
    let seq: Vec<(Layer, bool)> = stack.layers.iter().cloned().map(|l| (l, false)).collect();
    let (sa, _) = expand(&seq, &provider, wavelengths, &HashMap::new(), ExpandOptions::deterministic())?;
    let (sol, warnings) = solver::solve_arrays(
        &sa.indices,
        &sa.thicknesses,
        &sa.incoherent,
        &sa.rough_types,
        &sa.rough_vals,
        wavelengths,
        &angles,
        false,
        mask,
        mode,
    )?;
    let mut real = sol.f64maps;
    for (chan, quads) in sol.dispmaps {
        let names = match chan.as_str() {
            "R_s" => ["GD_R_s", "GDD_R_s", "TOD_R_s", "FOD_R_s"],
            "R_p" => ["GD_R_p", "GDD_R_p", "TOD_R_p", "FOD_R_p"],
            "T_s" => ["GD_T_s", "GDD_T_s", "TOD_T_s", "FOD_T_s"],
            _ => ["GD_T_p", "GDD_T_p", "TOD_T_p", "FOD_T_p"],
        };
        for (name, values) in names.iter().zip(quads) {
            real.push((name.to_string(), values));
        }
    }
    Ok(Solved { wavelengths: wavelengths.to_vec(), angles, real, complex: sol.c64maps, warnings })
}

impl Solved {
    /// The Veil spectra dict (`run_solve`'s return value).
    pub fn to_value(self, coherence: &str, family: &str) -> Value {
        let (n_a, n_w) = (self.angles.len(), self.wavelengths.len());
        let shape = if n_a == 1 { vec![n_w] } else { vec![n_a, n_w] };
        let mut channels: ValueMap = IndexMap::new();
        for (name, values) in self.real {
            channels.insert(
                name,
                Array::from_vec(values, shape.clone()).expect("a channel fills the grid").into(),
            );
        }
        for (name, values) in self.complex {
            let values: Vec<array::Complex64> =
                values.into_iter().map(|c| array::Complex64 { re: c.re, im: c.im }).collect();
            channels.insert(
                name,
                Array::from_vec(values, shape.clone()).expect("a channel fills the grid").into(),
            );
        }
        let mut out: ValueMap = IndexMap::new();
        out.insert("wavelengths".into(), Array::vector(self.wavelengths).into());
        out.insert("angles".into(), Array::vector(self.angles).into());
        out.insert("channels".into(), Value::Map(Arc::new(channels)));
        out.insert("coherence".into(), Value::str(coherence));
        out.insert("family".into(), Value::str(family));
        // The engine's advisories (a stack too thin to decohere): Python's
        // path raises them as warnings; a payload carries them when there
        // are any.
        if !self.warnings.is_empty() {
            out.insert("warnings".into(), Value::list(self.warnings.into_iter().map(Value::str).collect()));
        }
        Value::Map(Arc::new(out))
    }
}

/// [`solve_arrays`] with Navette's panics caught: a kernel never unwinds
/// into the host (manifest, native kernels' rule 2). Navette asserts some
/// shapes (a Table's `n_data` and `k_data` grids) instead of returning an
/// error; here that is the solve's error.
pub fn solve_caught(
    structure: &Value,
    wavelengths: &[f64],
    angles: &[f64],
    coherence: &str,
    family: &str,
) -> Result<Solved, String> {
    let run =
        std::panic::AssertUnwindSafe(|| solve_arrays(structure, wavelengths, angles, coherence, family));
    match std::panic::catch_unwind(run) {
        Ok(result) => result,
        Err(panic) => {
            let text = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "a panic".into());
            Err(format!("navette: {}", text.lines().next().unwrap_or("")))
        }
    }
}

/// [`solve_arrays`] from kernel inputs: `structure`, `wavelengths`,
/// `angles` (optional; else the `angle` parameter), `coherence`, `family`.
pub fn solve(inputs: &ValueMap) -> Result<Value, String> {
    let structure = inputs.get("structure").filter(|v| !v.is_none()).ok_or("empty — wire a Stack node")?;
    let wl =
        inputs.get("wavelengths").filter(|v| !v.is_none()).ok_or("empty — wire a Wavelength Grid node")?;
    let wavelengths = floats(wl, "the wavelength grid")?;
    let angles = match inputs.get("angles").filter(|v| !v.is_none()) {
        Some(a) => {
            let a = floats(a, "the angle sweep")?;
            if a.is_empty() || a.iter().any(|x| !x.is_finite() || *x < 0.0 || *x > 90.0) {
                return Err("angle sweep must be non-empty, finite and within [0°, 90°]".into());
            }
            a
        }
        None => vec![inputs.get("angle").and_then(Value::as_f64).unwrap_or(0.0)],
    };
    let text = |k: &str, d: &str| inputs.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
    let (coherence, family) = (text("coherence", "front_block"), text("family", "rt"));
    Ok(solve_caught(structure, &wavelengths, &angles, &coherence, &family)?.to_value(&coherence, &family))
}

/// The `veil.solve` kernel.
pub struct VeilSolve;

impl Kernel for VeilSolve {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(KernelError::new("cancelled"));
        }
        let spectra = solve(inputs).map_err(KernelError::new)?;
        Ok(KernelOutput::Scalar(spectra))
    }
}

/// The catalog entries (`weave_core::kernels::Catalog::add`).
pub fn entries() -> Vec<Entry> {
    let port = |name: &str, datatype: &str| PortDecl {
        name: name.into(),
        datatype: datatype.into(),
        description: String::new(),
    };
    let choice = |name: &str, label: &str, opts: &[&str]| ControlDecl {
        kind: "choice".into(),
        name: Some(name.into()),
        label: Some(label.into()),
        description: Some(String::new()),
        role: Some("INTERNAL".into()),
        datatype: Some("string".into()),
        persisted: Some(true),
        default: Some(json!(opts[0])),
        options: Some(
            opts.iter()
                .map(|s| OptionDecl { label: (*s).into(), value: json!(s), children: Vec::new() })
                .collect(),
        ),
        option_pairs: Some(vec![false; opts.len()]),
        debounce_ms: Some(0),
        ..Default::default()
    };
    let coherence_names: Vec<&str> = COHERENCE_MODES.iter().map(|(n, _)| *n).collect();
    let decl = Declaration {
        format: FORMAT.into(),
        kind: "VeilSolve".into(),
        module: "veil.solve".into(),
        language: "rust".into(),
        provider: "native".into(),
        source: "native".into(),
        meta: Meta {
            name: Some("Solve".into()),
            title: Some("Solve".into()),
            class: Some("Veil".into()),
            subclass: Some("Solve".into()),
            description: Some(
                "S-matrix solve of a structure over a wavelength grid (native, on the navette crate)".into(),
            ),
            tags: vec!["veil".into(), "optics".into(), "thin film".into(), "native".into()],
            ..Default::default()
        },
        execution: "native".into(),
        inputs: vec![
            port("structure", "veil_structure"),
            port("wavelengths", "ndarray"),
            port("angles", "ndarray"),
        ],
        outputs: vec![port("spectra", "veil_spectra")],
        controls: vec![
            choice("family", "Family", &FAMILIES),
            choice("coherence", "Coherence", &coherence_names),
            ControlDecl {
                kind: "float".into(),
                name: Some("angle".into()),
                label: Some("Angle".into()),
                description: Some(String::new()),
                role: Some("INTERNAL".into()),
                datatype: Some("float".into()),
                persisted: Some(true),
                default: Some(json!(0.0)),
                minimum: Some(0.0),
                maximum: Some(90.0),
                step: Some(1.0),
                decimals: Some(2),
                suffix: Some(" deg".into()),
                debounce_ms: Some(0),
                ..Default::default()
            },
        ],
        native_kernel: Some("veil.solve".into()),
        ..Default::default()
    };
    vec![Entry::new("veil.solve", decl, || Box::new(VeilSolve))]
}

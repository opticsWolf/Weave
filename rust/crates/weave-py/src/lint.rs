// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Declarations and the declaration lint (manifest P1) from Python:
//! `weave_rs.lint`, `weave_rs.declaration_signature`,
//! `weave_rs.native_declarations`, `weave_rs.update_state_manifest`.
//!
//! Declarations cross as JSON text (`json.dumps` of what
//! `weave.spec.declaration.declare` returns), findings come back as dicts
//! with the fields of `weave_lint::Finding`.

use std::collections::HashSet;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use weave_core::declaration::Declaration;
use weave_lint::{Finding, Options};

use crate::catalog;

fn parse(text: &str) -> PyResult<Vec<Declaration>> {
    weave_lint::parse_declarations(text).map_err(PyValueError::new_err)
}

fn finding_dict<'py>(py: Python<'py>, f: &Finding) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("rule", &f.rule)?;
    d.set_item("severity", f.severity.name())?;
    d.set_item("plugin", &f.plugin)?;
    d.set_item("kind", &f.kind)?;
    d.set_item("location", &f.location)?;
    d.set_item("message", &f.message)?;
    d.set_item("fix", &f.fix)?;
    Ok(d)
}

fn json_value(text: &str, what: &str) -> PyResult<serde_json::Value> {
    serde_json::from_str(text).map_err(|e| PyValueError::new_err(format!("{what}: {e}")))
}

fn run(
    declarations: &str,
    plugin: &str,
    known_types: Option<Vec<String>>,
    manifest: Option<&str>,
) -> PyResult<Vec<Finding>> {
    let decls = parse(declarations)?;
    let opts = Options {
        plugin: plugin.to_string(),
        known_types: known_types.map(|t| t.into_iter().collect::<HashSet<_>>()),
    };
    let mut findings = weave_lint::lint_all(&decls, &opts);
    if let Some(manifest) = manifest {
        let manifest = json_value(manifest, "the state manifest")?;
        findings.extend(weave_lint::check_manifest(&manifest, &decls, &opts).map_err(PyValueError::new_err)?);
    }
    Ok(findings)
}

/// Lint declarations (tier 1): `declarations` is JSON text -- one, a list,
/// or `{"declarations": [...]}`. With `known_types`, port types must be
/// among them; with `manifest` (a state manifest's JSON text), saved-state
/// changes are checked against it. Returns the findings as dicts.
#[pyfunction]
#[pyo3(signature = (declarations, plugin="", known_types=None, manifest=None))]
pub fn lint<'py>(
    py: Python<'py>,
    declarations: &str,
    plugin: &str,
    known_types: Option<Vec<String>>,
    manifest: Option<&str>,
) -> PyResult<Vec<Bound<'py, PyDict>>> {
    run(declarations, plugin, known_types, manifest)?.iter().map(|f| finding_dict(py, f)).collect()
}

/// As [`lint`], the findings as SARIF 2.1.0 JSON text.
#[pyfunction]
#[pyo3(signature = (declarations, plugin="", known_types=None, manifest=None))]
pub fn lint_sarif(
    declarations: &str,
    plugin: &str,
    known_types: Option<Vec<String>>,
    manifest: Option<&str>,
) -> PyResult<String> {
    let findings = run(declarations, plugin, known_types, manifest)?;
    serde_json::to_string_pretty(&weave_lint::to_sarif(&findings))
        .map_err(|e| PyValueError::new_err(e.to_string()))
}

/// The state signature of one declaration (JSON text), as `weave-lint`
/// computes it.
#[pyfunction]
pub fn declaration_signature(declaration: &str) -> PyResult<String> {
    let decls = parse(declaration)?;
    match decls.as_slice() {
        [one] => Ok(one.signature()),
        _ => Err(PyValueError::new_err("one declaration, please")),
    }
}

/// Every native kernel's declaration, as JSON text (a list).
#[pyfunction]
pub fn native_declarations() -> PyResult<String> {
    let catalog = catalog();
    let decls: Vec<Declaration> = catalog
        .kinds()
        .into_iter()
        .map(|kind| Declaration::from_spec(kind, &catalog.get(kind).expect("listed").spec))
        .collect();
    serde_json::to_string(&decls).map_err(|e| PyValueError::new_err(e.to_string()))
}

/// The state manifest (JSON text) with the declarations' signatures and
/// state versions recorded; returns the new JSON text.
#[pyfunction]
pub fn update_state_manifest(manifest: &str, declarations: &str) -> PyResult<String> {
    let manifest = json_value(manifest, "the state manifest")?;
    let updated =
        weave_lint::update_manifest(&manifest, &parse(declarations)?).map_err(PyValueError::new_err)?;
    let mut text =
        serde_json::to_string_pretty(&updated).map_err(|e| PyValueError::new_err(e.to_string()))?;
    text.push('\n');
    Ok(text)
}

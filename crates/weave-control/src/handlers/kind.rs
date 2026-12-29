// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The declaration-reading methods of `weave-control 1.1-draft`:
//! `graph.kinds`' compact index and full palette rows, `kind.describe`
//! with its derived `trigger`, `availability`, `reads_as` and `types`,
//! `kind.preview` for a dynamic kind's facts, and `types.describe`.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value as J, json};
use weave_core::types::{Cast, Conversion, GENERIC, TypeRegistry};

use crate::ops::Fields;
use crate::{Control, RpcError, Session};

/// One compact row of `graph.kinds` (`detail: "index"`).
pub(crate) fn index_row(decl: &J, availability: &str) -> J {
    let meta = &decl["meta"];
    let kind = decl["kind"].as_str().unwrap_or("");
    let name = meta["name"].as_str().or_else(|| meta["title"].as_str()).unwrap_or(kind);
    let summary = meta["summary"].as_str().or_else(|| meta["description"].as_str()).unwrap_or("");
    let ports = |side: &str| -> Vec<String> {
        decl["ports"][side]
            .as_array()
            .map(|ports| {
                ports
                    .iter()
                    .filter_map(|p| {
                        let name = p["name"].as_str()?;
                        let ty = p["type"].as_str()?;
                        Some(format!("{name}:{ty}"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let class = meta["class"].as_str().unwrap_or("");
    let demo = class.eq_ignore_ascii_case("Demo");
    json!({
        "kind": kind,
        "name": name,
        "class": class,
        "subclass": meta["subclass"].as_str().unwrap_or(""),
        "summary": summary,
        "ports": {"inputs": ports("inputs"), "outputs": ports("outputs")},
        "execution": decl["execution"].as_str().unwrap_or(""),
        "dynamic": decl["structure"]["dynamic"].as_bool().unwrap_or(false),
        "availability": availability,
        "demo": demo,
    })
}

/// Whether *decl*'s index row matches a `graph.kinds` search *query*:
/// its kind, name, summary, tags, aliases, port types and `name:type`
/// spellings.
pub(crate) fn query_matches(decl: &J, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let meta = &decl["meta"];
    let mut hay: Vec<String> = Vec::new();
    for v in [
        &decl["kind"],
        &decl["module"],
        &meta["name"],
        &meta["title"],
        &meta["summary"],
        &meta["description"],
    ] {
        if let Some(s) = v.as_str() {
            hay.push(s.to_lowercase());
        }
    }
    for key in ["tags", "aliases"] {
        if let Some(items) = meta[key].as_array() {
            for item in items {
                if let Some(s) = item.as_str() {
                    hay.push(s.to_lowercase());
                }
            }
        }
    }
    for side in ["inputs", "outputs"] {
        if let Some(ports) = decl["ports"][side].as_array() {
            for p in ports {
                let name = p["name"].as_str().unwrap_or("");
                let ty = p["type"].as_str().unwrap_or("");
                if !name.is_empty() {
                    hay.push(name.to_lowercase());
                }
                if !ty.is_empty() {
                    hay.push(ty.to_lowercase());
                }
                if !name.is_empty() || !ty.is_empty() {
                    hay.push(format!("{name}:{ty}").to_lowercase());
                }
            }
        }
    }
    hay.iter().any(|s| s.contains(&q))
}

fn declaration_of(s: &mut dyn Session, kind: &str) -> Result<J, RpcError> {
    s.kinds()?
        .into_iter()
        .find(|d| d["kind"].as_str() == Some(kind))
        .ok_or_else(|| RpcError::new(RpcError::DOCUMENT, format!("no declaration of {kind:?} (graph.kinds)")))
}

fn manual_execution(execution: &str) -> bool {
    execution == "manual" || execution.ends_with("_manual")
}

fn derived_actions(decl: &J) -> Vec<J> {
    decl["controls"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|c| c["kind"].as_str() == Some("action"))
                .map(|c| {
                    json!({
                        "name": c["name"],
                        "label": c["label"],
                        "effect": c["effect"],
                        "description": c["description"],
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Where a display-only kind puts its result, when it has no output port.
fn derived_reads_as(decl: &J) -> Option<String> {
    let has_outputs = decl["ports"]["outputs"].as_array().is_some_and(|p| !p.is_empty());
    if has_outputs {
        return None;
    }
    decl["controls"].as_array()?.iter().find_map(|c| {
        let shown = c["kind"].as_str() == Some("display") || c["role"].as_str() == Some("DISPLAY");
        if !shown {
            return None;
        }
        let name = c["name"].as_str()?;
        Some(format!("control:{name}"))
    })
}

fn trigger_of(decl: &J) -> (String, Vec<String>, Option<String>) {
    let execution = decl["execution"].as_str().unwrap_or("");
    if !manual_execution(execution) {
        return ("automatic".into(), Vec::new(), None);
    }
    let actions: Vec<String> = decl["controls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["kind"].as_str() == Some("action"))
        .filter_map(|c| c["name"].as_str().map(str::to_string))
        .collect();
    let note = if actions.is_empty() {
        "evaluate leaves the action unrun; this kind declares no action to call".to_string()
    } else {
        let names: Vec<String> = actions.iter().map(|a| format!("\"{a}\"")).collect();
        format!("evaluate leaves the action unrun; call node.press with action {}", names.join(" or "))
    };
    ("manual".into(), actions, Some(note))
}

fn port_type_names(decl: &J) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for side in ["inputs", "outputs"] {
        for p in decl["ports"][side].as_array().into_iter().flatten() {
            if let Some(ty) = p["type"].as_str()
                && seen.insert(ty.to_string())
            {
                out.push(ty.to_string());
            }
        }
    }
    out
}

fn type_description(name: &str) -> String {
    match name {
        "generic" | "any" => {
            "Any value; connects to any typed input (except Exec and Dummy) and is checked and converted at run time."
                .into()
        }
        "float" => "64-bit floating point number.".into(),
        "int" => "64-bit integer.".into(),
        "bool" => "Boolean value.".into(),
        "string" => "Text.".into(),
        "ndarray" => "N-dimensional numeric array with a dtype and a shape.".into(),
        "dataframe" => "Table of typed columns (a data frame).".into(),
        "list" => "Ordered list of values.".into(),
        "dict" | "json" => "Mapping or JSON document.".into(),
        "bytes" => "Raw byte buffer.".into(),
        "filepath" => "Path to a file.".into(),
        "dirpath" => "Path to a folder.".into(),
        "dirpath_list" => "List of folder paths.".into(),
        "pathbase" => "Path to a file or a folder.".into(),
        "datetime" => "Date and time.".into(),
        "color" => "Colour value.".into(),
        "exec" => "Flow pulse (an execution trigger), carrying no value.".into(),
        _ => format!("`{name}` port value."),
    }
}

fn type_encoding(name: &str) -> String {
    match name {
        "generic" | "any" => "null".into(),
        "float" => "1.5".into(),
        "int" => "42".into(),
        "bool" => "true".into(),
        "string" => "\"hello\"".into(),
        "ndarray" => "{\"__array__\":{\"data\":[1.0,2.0],\"dtype\":\"float64\",\"shape\":[2]}}".into(),
        "dataframe" => {
            "{\"$table\":{\"rows\":1,\"cols\":1,\"shape\":[1,1],\"dtype\":\"float64\",\"columns\":[\"a\"]}}"
                .into()
        }
        "list" => "[1, 2, 3]".into(),
        "dict" | "json" => "{\"a\": 1}".into(),
        "bytes" => "\"aGVsbG8=\"".into(),
        "filepath" => "\"C:/tmp/data.txt\"".into(),
        "dirpath" => "\"C:/tmp\"".into(),
        "dirpath_list" => "[\"C:/tmp/a\", \"C:/tmp/b\"]".into(),
        "pathbase" => "\"C:/tmp/data.txt\"".into(),
        "datetime" => "\"2026-01-02T03:04:05\"".into(),
        "color" => "\"#336699\"".into(),
        "exec" => "null".into(),
        _ => "null".into(),
    }
}

/// Whether a cast from *source* to *target* widens without losing
/// information (a numeric widening or a primitive rendered as text).
/// Note: `("int", "float")` is exact only for `|n| <= 2^53` (IEEE 754 `f64`).
fn widening(source: &str, target: &str) -> bool {
    matches!(
        (source, target),
        ("bool", "int" | "float" | "string")
            | ("int", "float" | "string")
            | ("float", "string")
            | ("filepath" | "dirpath" | "pathbase" | "dirpath_list", "string")
    )
}

/// Whether a native cast may fail or lose information (`"lossy"`).
fn lossy_native(source: &str, target: &str) -> bool {
    matches!(
        (source, target),
        ("number" | "float" | "int" | "string", "bool")
            | ("number", "int")
            | ("json", "list" | "dict")
            | ("bytes", "string")
            | ("string" | "dirpath" | "list", "dirpath_list")
            | ("list" | "dict" | "json" | "ndarray", "dataframe")
            | ("dataframe", "ndarray")
            | ("ndarray", "list")
    )
}

/// The note `kind.describe`'s `types` and `types.describe` give for one
/// registered port type.
pub(crate) fn type_note(types: &TypeRegistry, id: i32) -> J {
    let name = types.name(id).to_lowercase();
    let mut casts = Map::new();
    for target in types.ids() {
        if target == id {
            continue;
        }
        let Some(conv) = types.conversion(id, target) else { continue };
        let target_name = types.name(target).to_lowercase();
        let kind = match conv {
            Conversion::Keep => "lossless",
            Conversion::Cast(Cast::PassThrough) => "lossless",
            Conversion::ByValue => "runtime",
            Conversion::Cast(Cast::Native(_)) => {
                if target_name == "ndarray" && name != "ndarray" && name != "dataframe" {
                    "elementwise"
                } else if lossy_native(&name, &target_name) {
                    "lossy"
                } else {
                    "lossless"
                }
            }
            Conversion::Cast(Cast::Host) => {
                if widening(&name, &target_name) {
                    "lossless"
                } else {
                    "host"
                }
            }
        };
        casts.insert(target_name, json!(kind));
    }
    let meta = types.meta(id);
    let description = meta.and_then(|m| m.description.clone()).unwrap_or_else(|| type_description(&name));
    let encoding = meta.and_then(|m| m.encoding.clone()).unwrap_or_else(|| type_encoding(&name));
    let mut out = json!({
        "description": description,
        "encoding": encoding,
        "casts": casts,
        "generic": id == GENERIC,
    });
    if let Some(meta) = meta {
        out["required_keys"] = json!(meta.required_keys);
        if let Some(schema) = &meta.schema {
            out["schema"] = json!(schema);
        }
    }
    out
}

fn type_notes(s: &mut dyn Session, names: &[String]) -> Result<J, RpcError> {
    if names.is_empty() {
        return Ok(json!({}));
    }
    let mut out = Map::new();
    s.graph(&mut |eng, _doc| {
        for name in names {
            let key = name.to_lowercase();
            let id = match key.as_str() {
                "generic" | "any" => GENERIC,
                _ => eng
                    .types
                    .lookup(name)
                    .ok_or_else(|| RpcError::params(format!("kind.describe: unknown port type {name:?}")))?,
            };
            if id != GENERIC && eng.types.name(id).to_lowercase() != key {
                return Err(RpcError::params(format!("kind.describe: unknown port type {name:?}")));
            }
            out.insert(name.clone(), type_note(&eng.types, id));
        }
        Ok(())
    })?;
    Ok(J::Object(out))
}

pub(crate) fn kind_describe(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let kind = p.str("kind")?;
    let decl = declaration_of(s, &kind)?;
    let availability = s.kind_availability(&kind)?;
    let (trigger, trigger_actions, trigger_note) = trigger_of(&decl);
    let reads_as = derived_reads_as(&decl);
    let actions = derived_actions(&decl);
    let types = type_notes(s, &port_type_names(&decl))?;
    let mut out = decl;
    if let Some(obj) = out.as_object_mut() {
        obj.insert("trigger".into(), json!(trigger));
        obj.insert("availability".into(), json!(availability));
        obj.insert("reads_as".into(), reads_as.map(J::String).unwrap_or(J::Null));
        obj.insert("types".into(), types);
        if !actions.is_empty() {
            obj.insert("actions".into(), J::Array(actions));
        }
        if trigger == "manual" {
            obj.insert(
                "trigger_action".into(),
                trigger_actions.first().cloned().map(J::String).unwrap_or(J::Null),
            );
            obj.insert("trigger_actions".into(), json!(trigger_actions));
            obj.insert("trigger_note".into(), trigger_note.map(J::String).unwrap_or(J::Null));
        }
    }
    Ok(out)
}

fn exact_int(value: &J) -> Option<i128> {
    value.as_i64().map(i128::from).or_else(|| value.as_u64().map(i128::from))
}

fn number_cmp(value: &J, bound: &J) -> Option<std::cmp::Ordering> {
    if let (Some(a), Some(b)) = (exact_int(value), exact_int(bound)) {
        return Some(a.cmp(&b));
    }
    value.as_f64()?.partial_cmp(&bound.as_f64()?)
}

fn check_fact(kind: &str, name: &str, fact: &J, value: &J) -> Result<(), RpcError> {
    let ty = fact["type"].as_str().unwrap_or("");
    let ok_type = match ty {
        "int" => value.as_i64().is_some() || value.as_u64().is_some_and(|n| n <= i64::MAX as u64),
        "float" | "number" => value.as_f64().is_some(),
        "bool" => value.is_boolean(),
        "string" => value.is_string(),
        "int_list" => value.as_array().is_some_and(|items| {
            items.iter().all(|v| v.as_i64().is_some() || v.as_u64().is_some_and(|n| n <= i64::MAX as u64))
        }),
        "array" | "list" => value.is_array(),
        "" | "any" | "json" => true,
        _ => false,
    };
    if !ok_type {
        return Err(RpcError::params(format!(
            "kind.preview: fact {name:?} of {kind} must be {ty}, got {value}"
        )));
    }
    if let Some(options) = fact.get("options").and_then(J::as_array)
        && !options.is_empty()
        && !options.iter().any(|option| {
            if option.is_number() && value.is_number() {
                number_cmp(value, option) == Some(std::cmp::Ordering::Equal)
            } else {
                option == value
            }
        })
    {
        let choices: Vec<String> = options.iter().map(J::to_string).collect();
        return Err(RpcError::params(format!(
            "kind.preview: fact {name:?} of {kind} is {value}, not one of {}",
            choices.join(", ")
        )));
    }
    if let Some(lo) = fact.get("minimum")
        && number_cmp(value, lo) == Some(std::cmp::Ordering::Less)
    {
        return Err(RpcError::params(format!(
            "kind.preview: fact {name:?} of {kind} is {value}, below its declared minimum {lo}"
        )));
    }
    if let Some(hi) = fact.get("maximum")
        && number_cmp(value, hi) == Some(std::cmp::Ordering::Greater)
    {
        return Err(RpcError::params(format!(
            "kind.preview: fact {name:?} of {kind} is {value}, above its declared maximum {hi}"
        )));
    }
    Ok(())
}

fn validated_facts(kind: &str, decl: &J, given: &J) -> Result<J, RpcError> {
    let Some(obj) = given.as_object() else {
        return Err(RpcError::params("kind.preview: \"facts\" must be an object"));
    };
    let declared = decl["structure"]["facts"].as_array().filter(|f| !f.is_empty());
    let mut merged = Map::new();
    if let Some(facts) = declared {
        for fact in facts {
            if let (Some(name), Some(default)) = (fact["name"].as_str(), fact.get("default"))
                && !default.is_null()
            {
                merged.insert(name.to_string(), default.clone());
            }
        }
    } else {
        // No facts declared yet (D3 fills them in): a dynamic kind's host
        // builds its structure from whatever facts it reads; a static kind
        // has no facts at all.
        if !decl["structure"]["dynamic"].as_bool().unwrap_or(false) && !obj.is_empty() {
            return Err(RpcError::params(format!(
                "kind.preview: {kind} is not dynamic and declares no facts"
            )));
        }
        return Ok(J::Object(obj.clone()));
    }
    for (name, value) in obj {
        let Some(fact) =
            declared.and_then(|facts| facts.iter().find(|f| f["name"].as_str() == Some(name.as_str())))
        else {
            return Err(RpcError::params(format!(
                "kind.preview: unknown fact {name:?} for {kind}; this kind declares none by that name"
            )));
        };
        check_fact(kind, name, fact, value)?;
        merged.insert(name.clone(), value.clone());
    }
    Ok(J::Object(merged))
}

pub(crate) fn kind_icons(_c: &mut Control, s: &mut dyn Session, _p: Fields<'_>) -> Result<J, RpcError> {
    s.kind_icons()
}

pub(crate) fn kind_preview(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let kind = p.str("kind")?;
    let decl = declaration_of(s, &kind)?;
    let given = match p.get("facts") {
        None | Some(J::Null) => json!({}),
        Some(other) => other.clone(),
    };
    let facts = validated_facts(&kind, &decl, &given)?;
    let spliced = s.kind_preview(&kind, &facts)?;
    let source = spliced.as_ref().unwrap_or(&decl);
    let ports = source.get("ports").cloned().unwrap_or_else(|| json!({"inputs": [], "outputs": []}));
    let controls = source.get("controls").cloned().unwrap_or_else(|| json!([]));
    Ok(json!({"kind": kind, "facts": facts, "ports": ports, "controls": controls}))
}

pub(crate) fn types_describe(_c: &mut Control, s: &mut dyn Session, p: Fields<'_>) -> Result<J, RpcError> {
    let only: Option<Vec<String>> = match p.get("only") {
        None | Some(J::Null) => None,
        Some(J::Array(items)) => Some(
            items
                .iter()
                .map(|v| {
                    v.as_str().map(str::to_string).ok_or_else(|| {
                        RpcError::params("types.describe: \"only\" must be a list of type names")
                    })
                })
                .collect::<Result<_, _>>()?,
        ),
        Some(_) => return Err(RpcError::params("types.describe: \"only\" must be a list of type names")),
    };
    let mut out = Map::new();
    s.graph(&mut |eng, _doc| {
        if let Some(only) = &only {
            for requested in only {
                let key = requested.to_lowercase();
                let id =
                    if key == "generic" || key == "any" { GENERIC } else { eng.types.resolve(requested) };
                let canonical =
                    if id == GENERIC { "generic".to_string() } else { eng.types.name(id).to_lowercase() };
                if canonical != key {
                    return Err(RpcError::params(format!("types.describe: unknown type {requested:?}")));
                }
                out.insert(canonical, type_note(&eng.types, id));
            }
        } else {
            for id in eng.types.ids() {
                let name = eng.types.name(id).to_lowercase();
                out.insert(name, type_note(&eng.types, id));
            }
        }
        Ok(())
    })?;
    let sorted: BTreeMap<String, J> = out.into_iter().collect();
    Ok(json!({"types": sorted}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_fact_compares_large_integers_exactly() {
        let min_fact = json!({"type": "int", "minimum": 9_007_199_254_740_993_i64});
        assert!(check_fact("Demo", "n", &min_fact, &json!(9_007_199_254_740_993_i64)).is_ok());
        assert!(
            check_fact("Demo", "n", &min_fact, &json!(9_007_199_254_740_992_i64)).is_err(),
            "2^53 must be rejected against minimum 2^53 + 1"
        );

        let max_fact = json!({"type": "int", "maximum": 9_007_199_254_740_992_i64});
        assert!(check_fact("Demo", "n", &max_fact, &json!(9_007_199_254_740_992_i64)).is_ok());
        assert!(
            check_fact("Demo", "n", &max_fact, &json!(9_007_199_254_740_993_i64)).is_err(),
            "2^53 + 1 must be rejected against maximum 2^53"
        );
    }

    #[test]
    fn check_fact_accepts_options_and_int_lists() {
        let mode = json!({"type": "string", "options": ["join", "split"]});
        assert!(check_fact("Demo", "mode", &mode, &json!("join")).is_ok());
        let err = check_fact("Demo", "mode", &mode, &json!("bogus")).unwrap_err();
        assert!(err.message.contains("not one of"), "{err}");

        let shape = json!({"type": "int_list"});
        assert!(check_fact("Demo", "shape", &shape, &json!([2, 3])).is_ok());
        assert!(check_fact("Demo", "shape", &shape, &json!([2, "x"])).is_err());
        assert!(check_fact("Demo", "shape", &shape, &json!(3)).is_err());
        assert!(check_fact("Demo", "shape", &shape, &json!([u64::MAX])).is_err());

        let num_opt = json!({"type": "number", "options": [1, 2.5]});
        assert!(check_fact("Demo", "k", &num_opt, &json!(1.0)).is_ok());
        assert!(check_fact("Demo", "k", &num_opt, &json!(2.5)).is_ok());
        assert!(check_fact("Demo", "k", &num_opt, &json!(3.0)).is_err());
    }
}

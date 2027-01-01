// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `weave-declaration` schema and `weave_core::declaration` agree.
//!
//! Silk vendors the schema to check its node kinds (SILK_RUST_PLAN R3), so
//! a field the Rust type gains or drops must show up in the schema too.
//! This holds them together without a JSON Schema engine: the schema's
//! field lists and enums are compared with the type and its constants, and
//! every native declaration's keys and values are checked against them.

use std::collections::BTreeSet;

use serde_json::{Value as J, json};
use weave_core::declaration::{
    CONTROL_KINDS, ControlDecl, Declaration, EXECUTIONS, Effects, FORMAT, Meta, OptionDecl, PortDecl,
    ShowWhen, StateDecl, StructureDecl, StructureFact,
};

fn schema() -> J {
    // The newest one, a draft too: the type is what the next revision has.
    let rev = weave_contracts::revisions("weave-declaration")
        .max_by_key(|r| (r.major, r.minor))
        .expect("a weave-declaration revision");
    serde_json::from_str(rev.file("declaration.schema.json").expect("declaration.schema.json")).unwrap()
}

fn props(node: &J) -> BTreeSet<String> {
    node["properties"].as_object().expect("properties").keys().cloned().collect()
}

fn keys(v: &J) -> BTreeSet<String> {
    v.as_object().expect("an object").keys().cloned().collect()
}

fn strings(v: &J) -> BTreeSet<String> {
    v.as_array().expect("an array").iter().map(|s| s.as_str().unwrap_or("").to_string()).collect()
}

/// A declaration with every field present, so serializing it names them all.
fn full() -> Declaration {
    Declaration {
        format: FORMAT.into(),
        kind: "K".into(),
        resident: true,
        effects: Effects {
            reads: vec!["fs".into()],
            writes: vec!["fs".into()],
            destructive: true,
            net: true,
            gpu: true,
            deterministic: false,
            cost: "moderate".into(),
        },
        meta: Meta {
            name: Some("n".into()),
            summary: Some("s".into()),
            aliases: vec!["alias".into()],
            supersedes: vec!["Old".into()],
            ..Default::default()
        },
        inputs: vec![PortDecl {
            name: "x".into(),
            datatype: "float".into(),
            required: Some(true),
            fallback: Some("control:x".into()),
            shape_hint: Some("scalar".into()),
            streams: Some(false),
            description: String::new(),
        }],
        outputs: vec![PortDecl {
            name: "y".into(),
            datatype: "float".into(),
            required: Some(false),
            fallback: None,
            shape_hint: None,
            streams: Some(true),
            description: String::new(),
        }],
        controls: vec![ControlDecl {
            kind: "tree".into(),
            name: Some("c".into()),
            label: Some("C".into()),
            label_above: Some(true),
            description: Some(String::new()),
            role: Some("INTERNAL".into()),
            datatype: Some("string".into()),
            persisted: Some(true),
            default: Some(json!("")),
            show_when: Some(ShowWhen { control: "m".into(), values: vec![json!(1)] }),
            minimum: Some(0.0),
            maximum: Some(1.0),
            step: Some(0.1),
            decimals: Some(2),
            suffix: Some("s".into()),
            text: Some("t".into()),
            options: Some(vec![OptionDecl {
                label: "a".into(),
                value: json!("a"),
                doc: Some("the a option".into()),
                children: vec![OptionDecl { label: "b".into(), value: json!("b"), ..Default::default() }],
                settings: vec![ControlDecl {
                    kind: "int".into(),
                    name: Some("n".into()),
                    ..Default::default()
                }],
            }]),
            placeholder: Some("p".into()),
            multiline: Some(true),
            mode: Some("file".into()),
            filters: Some(vec!["*".into()]),
            history: Some(3),
            debounce_ms: Some(10),
            muted: Some(false),
            format: Some("plain".into()),
            lines: Some(2),
            language: Some("rust".into()),
            columns: Some(vec!["a".into()]),
            columns_of: Some("t".into()),
            editable: Some(true),
            checkable: Some(true),
            settings_in: Some("s".into()),
            on_click: Some("go".into()),
            effect: Some("recompute".into()),
            enabled: Some(true),
            icon: Some("star".into()),
            tone: Some("info".into()),
            icon_only: Some(true),
            widget_class: Some("W".into()),
            tall: Some(true),
            view: Some(json!({"format": "weave-control-view-1", "root": {"label": "a"}})),
            owns: Some(vec!["a".into()]),
        }],
        structure: StructureDecl {
            keys: vec!["c".into()],
            dynamic: true,
            facts: vec![StructureFact {
                name: "dims".into(),
                datatype: "int".into(),
                source: Some("control:dims".into()),
                minimum: Some(1.0),
                maximum: Some(8.0),
                options: Some(vec![json!(1), json!(2), json!(4), json!(8)]),
                default: Some(json!(1)),
                doc: Some("Number of dimensions.".into()),
            }],
            shape_doc: Some("One per dimension.".into()),
        },
        native_kernel: Some("k".into()),
        state: StateDecl { api: 2, signature: "sha256:0".into() },
        ..Default::default()
    }
}

#[test]
fn the_schema_names_every_field_the_type_has() {
    let s = schema();
    let d = serde_json::to_value(full()).unwrap();
    assert_eq!(props(&s), keys(&d), "declaration fields");
    let defs = &s["$defs"];
    assert_eq!(props(&defs["meta"]), keys(&d["meta"]), "meta fields");
    assert_eq!(props(&defs["effects"]), keys(&d["effects"]), "effects fields");
    assert_eq!(props(&defs["ports"]), keys(&d["ports"]), "ports fields");
    assert_eq!(props(&defs["port"]), keys(&d["ports"]["inputs"][0]), "port fields");
    assert_eq!(props(&defs["control"]), keys(&d["controls"][0]), "control fields");
    assert_eq!(props(&defs["option"]), keys(&d["controls"][0]["options"][0]), "option fields");
    assert_eq!(props(&defs["control"]["properties"]["show_when"]), keys(&d["controls"][0]["show_when"]));
    assert_eq!(props(&defs["structure"]), keys(&d["structure"]), "structure fields");
    assert_eq!(props(&defs["structure_fact"]), keys(&d["structure"]["facts"][0]), "structure fact fields");
    assert_eq!(props(&defs["state"]), keys(&d["state"]), "state fields");
}

#[test]
fn the_schema_enums_are_the_core_constants() {
    let s = schema();
    assert_eq!(s["properties"]["format"]["const"], FORMAT);
    let kinds = strings(&s["$defs"]["control_kind"]["anyOf"][0]["enum"]);
    assert_eq!(kinds, CONTROL_KINDS.iter().map(|k| k.to_string()).collect());
    let mut executions = strings(&s["properties"]["execution"]["enum"]);
    assert!(executions.remove(""), "an absent execution is the empty string");
    assert_eq!(executions, EXECUTIONS.iter().map(|k| k.to_string()).collect());
}

#[test]
fn every_native_declaration_fits_the_schema() {
    let s = schema();
    let defs = &s["$defs"];
    let control_props = props(&defs["control"]);
    let kinds = strings(&defs["control_kind"]["anyOf"][0]["enum"]);
    let executions = strings(&s["properties"]["execution"]["enum"]);
    let roles = strings(&defs["control"]["properties"]["role"]["enum"]);
    let catalog = weave_stdlib::catalog();
    let mut seen = 0;
    for kind in catalog.kinds() {
        let d = serde_json::to_value(&catalog.get(kind).unwrap().declaration).unwrap();
        let top = keys(&d);
        assert!(top.is_subset(&props(&s)), "{kind}: {:?}", top.difference(&props(&s)).collect::<Vec<_>>());
        assert_eq!(d["format"], FORMAT, "{kind}");
        assert!(
            executions.contains(d["execution"].as_str().unwrap()),
            "{kind}: execution {}",
            d["execution"]
        );
        for c in d["controls"].as_array().unwrap() {
            let ck = keys(c);
            assert!(
                ck.is_subset(&control_props),
                "{kind}: {:?}",
                ck.difference(&control_props).collect::<Vec<_>>()
            );
            let ckind = c["kind"].as_str().unwrap();
            assert!(kinds.contains(ckind) || ckind.starts_with("x-"), "{kind}: control kind {ckind}");
            if let Some(role) = c.get("role") {
                assert!(roles.contains(role.as_str().unwrap()), "{kind}: role {role}");
            }
        }
        seen += 1;
    }
    assert!(seen > 30, "the standard library has its kinds ({seen})");
}

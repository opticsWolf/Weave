//! The revision table holds: frozen revisions are what they were frozen
//! as, the WIT parses, and references bind by the six rules.

use weave_contracts::{bind, bind_str, current, revisions, ContractRef, Policy, Status, TABLE};

#[test]
fn a_frozen_revision_is_what_it_was_frozen_as() {
    for rev in TABLE {
        match rev.status {
            Status::Draft => assert!(rev.frozen.is_none(), "{} is a draft and has no digest yet", rev.name()),
            _ => assert_eq!(
                rev.frozen,
                Some(rev.digest().as_str()),
                "{} changed since it was frozen: make a new revision, never edit one",
                rev.name()
            ),
        }
        assert!(!rev.files.is_empty() && rev.files.iter().all(|f| !f.text.trim().is_empty()), "{}", rev.name());
        assert!(!rev.binders.is_empty(), "{}", rev.name());
    }
}

#[test]
fn every_revision_of_the_kernel_contract_is_a_wit_package() {
    for rev in revisions("weave-node") {
        // The folder is one package, read as wit-bindgen reads a directory.
        let mut resolve = wit_parser::Resolve::default();
        let dir = std::env::temp_dir().join(format!("weave-wit-{}-{}", rev.major, rev.minor));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in rev.files {
            std::fs::write(dir.join(f.name), f.text).unwrap();
        }
        let (id, _) = resolve.push_dir(&dir).unwrap_or_else(|e| panic!("{}: {e:#}", rev.name()));
        let package = &resolve.packages[id];
        assert_eq!(package.name.to_string(), format!("weave:node@{}.{}.0", rev.major, rev.minor));
        let world = resolve.select_world(&[id], Some("node")).expect("the node world");
        let exports: Vec<String> =
            resolve.worlds[world].exports.keys().map(|k| resolve.name_world_key(k)).collect();
        assert!(exports.contains(&"describe".to_string()) && exports.contains(&"compute".to_string()), "{exports:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_plugin_schema_is_json() {
    for rev in revisions("weave-plugin") {
        let schema: serde_json::Value = serde_json::from_str(rev.file("manifest.schema.json").unwrap()).unwrap();
        assert_eq!(schema["$id"], rev.name());
    }
}

#[test]
fn a_stable_revision_binds_and_others_say_why_not() {
    let strict = Policy::default();
    let bound = bind_str("weave-node 1.0", strict).unwrap();
    assert_eq!(bound.revision.name(), "weave-node 1.0");
    assert!(bound.warning.is_none());
    assert_eq!(current("weave-control").unwrap().name(), "weave-control 1.0");

    let newer = bind_str("weave-node 1.7", strict).unwrap_err();
    assert_eq!(newer.rule, "WL401");
    assert!(newer.message.contains("weave-node 1.7") && newer.message.contains("binds weave-node 1.0"), "{newer}");
    assert_eq!(bind_str("weave-wire 1.0", strict).unwrap_err().rule, "WL400");
    assert_eq!(bind_str("weave-node", strict).unwrap_err().rule, "WL405");
    // A stable revision asked for as a draft is not that draft.
    assert_eq!(bind_str("weave-node 1.0-draft", Policy { drafts: true }).unwrap_err().rule, "WL401");
    let mut r = ContractRef::new("weave-node", 1, 0);
    r.draft = false;
    assert!(bind(&r, strict).is_ok());
}

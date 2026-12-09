// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The two declaration helpers the host and the guest SDK must agree on
//! byte for byte, so one copy answers both sides.

use serde_json::Value as Json;

/// True for vendor extension control kinds of the form `x-<vendor>.<kind>`,
/// where `<vendor>` and `<kind>` start with `[a-z]` and contain only `[a-z0-9_-]`.
///
/// A declaration written by a guest (`weave-node`'s finalize step) and read
/// by the host (`weave-core`'s reader, `weave-view`'s form builder) has to
/// classify a control the same way in all three places, or a persisted
/// control's state shape and the widget drawn for it disagree.
pub fn is_extension_control_kind(kind: &str) -> bool {
    let Some(rest) = kind.strip_prefix("x-") else {
        return false;
    };
    let Some((vendor, name)) = rest.split_once('.') else {
        return false;
    };
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    };
    valid(vendor) && valid(name)
}

/// JSON with object keys sorted at every level and no whitespace: the form
/// hashed into a declaration's `state.signature` (Python:
/// `json.dumps(sort_keys=True, separators=(",", ":"), ensure_ascii=False)`).
///
/// The guest SDK computes that signature and the host recomputes it, so the
/// two sides have to serialize equal declarations to the same bytes.
pub fn canonical_json(value: &Json) -> String {
    match value {
        Json::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let items: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Json::String(k.clone()), canonical_json(&map[k])))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        Json::Array(items) => format!("[{}]", items.iter().map(canonical_json).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_sorts_keys_at_every_level_without_spaces() {
        let v = json!({"b": [1, "x"], "a": {"d": true, "c": null}});
        assert_eq!(canonical_json(&v), r#"{"a":{"c":null,"d":true},"b":[1,"x"]}"#);
    }

    #[test]
    fn extension_control_kinds_need_a_vendor_and_a_name() {
        for good in ["x-acme.custom_slider", "x-a.b", "x-vendor-1.kind_2-3"] {
            assert!(is_extension_control_kind(good), "expected valid: {good}");
        }
        for bad in ["", "x-", "x-acme", "acme.kind", "x-Acme.kind", "x-.kind", "x-acme.", "x-ac me.kind"] {
            assert!(!is_extension_control_kind(bad), "expected invalid: {bad}");
        }
    }
}

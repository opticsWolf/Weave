// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-agent-ui/1`: the contract text, `methods.json` and the Rust wire
//! types in `weave_contracts::agent_ui` say the same thing, and the types
//! hold the contract's bounds.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use weave_contracts::agent_ui::{
    self, Ack, AgentOptions, AgentOptionsParams, BlobChunk, BlobGet, BlobHash, BlobPut, BlobStored, Content,
    DecisionAnswer, DecisionAnswerParams, DecisionList, DecisionListParams, DecisionQuestion,
    DecisionRequest, DecisionResolve, DecisionsEvent, Entry, EntryBody, Event, GrantList, GrantListParams,
    GrantSet, HistoryPage, HistoryPageParams, Limit, Method, PromptCancel, PromptSubmit, Role,
    RunActionParams, RunList, RunListParams, SessionEdit, SessionEdited, SessionTree, SessionTreeParams,
    Submitted, Surface, TranscriptDelta, TranscriptEvent,
};
use weave_contracts::{Binder, Policy, Status, bind_str, revisions};

fn methods_json() -> Value {
    serde_json::from_str(agent_ui::revision().file("methods.json").unwrap()).unwrap()
}

#[test]
fn the_revision_is_a_draft_with_its_own_binder() {
    let rev = agent_ui::revision();
    assert_eq!(rev.name(), "weave-agent-ui 1.0-draft");
    assert_eq!((rev.status, rev.frozen), (Status::Draft, None));
    assert_eq!(rev.binders, &[Binder::AgentUi]);
    assert_eq!(revisions(agent_ui::CONTRACT_NAME).count(), 1);
    // Drafts bind only with the flag, as every draft does.
    assert_eq!(bind_str("weave-agent-ui 1.0-draft", Policy::default()).unwrap_err().rule, "WL402");
    let bound = bind_str("weave-agent-ui 1.0-draft", Policy { drafts: true }).unwrap();
    assert_eq!(bound.revision.name(), rev.name());
    // The manifest's spelling names the major and obeys Policy::drafts.
    assert!(!agent_ui::known_contract(agent_ui::CONTRACT));
    assert_eq!(agent_ui::bind_contract(agent_ui::CONTRACT, Policy::default()).unwrap_err().rule, "WL402");
    assert!(agent_ui::known_contract_with(agent_ui::CONTRACT, Policy { drafts: true }));
    for unknown in [
        "weave-agent-ui/2",
        "weave-agent-ui",
        "weave-agent-ui/x",
        "weave-ui/1",
        "weave-agent-ui 1",
        "weave-agent-ui/1.0-draft",
    ] {
        assert!(!agent_ui::known_contract_with(unknown, Policy { drafts: true }), "{unknown}");
        assert_eq!(
            agent_ui::bind_contract(unknown, Policy::default()).unwrap_err().rule,
            "WL329",
            "{unknown}"
        );
    }
}

#[test]
fn methods_json_names_the_revision_and_its_bounds() {
    let doc = methods_json();
    let rev = agent_ui::revision();
    assert_eq!(doc["$id"], rev.name());
    assert_eq!(doc["contract"], rev.name());
    assert_eq!(doc["manifest"], agent_ui::CONTRACT);
    let limits = &doc["limits"];
    assert_eq!(limits["max_page_entries"], agent_ui::MAX_PAGE_ENTRIES);
    assert_eq!(limits["max_page_bytes"], agent_ui::MAX_PAGE_BYTES);
    assert_eq!(limits["inline_limit"], agent_ui::INLINE_LIMIT);
    assert_eq!(limits["preview_bytes"], agent_ui::PREVIEW_BYTES);
    assert_eq!(limits["max_blob_chunk"], agent_ui::MAX_BLOB_CHUNK);
    assert_eq!(limits["max_picture_bytes"], agent_ui::MAX_PICTURE_BYTES);
    assert_eq!(limits["max_delta_hz"], agent_ui::MAX_DELTA_HZ);
    assert_eq!(limits["max_question_prompt"], agent_ui::MAX_QUESTION_PROMPT);
    assert_eq!(limits["max_question_reason"], agent_ui::MAX_QUESTION_REASON);
    assert_eq!(limits["max_question_choices"], agent_ui::MAX_QUESTION_CHOICES);
    assert_eq!(limits["max_question_choice"], agent_ui::MAX_QUESTION_CHOICE);
    assert_eq!(limits["max_answer_text"], agent_ui::MAX_ANSWER_TEXT);
    assert_eq!(doc["stream"]["port"], agent_ui::TRANSCRIPT_PORT);
    assert_eq!(doc["events"][0]["display"], agent_ui::DECISIONS_DISPLAY);
}

#[test]
fn surfaces_and_methods_match_the_types() {
    let doc = methods_json();
    let surfaces: Vec<&str> =
        doc["surfaces"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(surfaces, Surface::ALL.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    for (row, surface) in doc["surfaces"].as_array().unwrap().iter().zip(Surface::ALL) {
        let methods: Vec<&str> =
            row["methods"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
        assert_eq!(methods, surface.methods().iter().map(|m| m.as_str()).collect::<Vec<_>>(), "{surface}");
        assert_eq!(surface.as_str().parse::<Surface>().unwrap(), *surface);
    }
    let methods = doc["methods"].as_array().unwrap();
    assert_eq!(
        methods.iter().map(|m| m["name"].as_str().unwrap()).collect::<Vec<_>>(),
        Method::ALL.iter().map(|m| m.as_str()).collect::<Vec<_>>()
    );
    for (row, method) in methods.iter().zip(Method::ALL) {
        assert_eq!(row["read_only"], method.read_only(), "{method}");
        let surface: Surface = row["surface"].as_str().unwrap().parse().unwrap();
        assert!(surface.methods().contains(method), "{method} under {surface}");
    }
    let events: Vec<&str> =
        doc["events"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(events, Event::ALL.iter().map(|e| e.as_str()).collect::<Vec<_>>());
    let codes: Vec<i64> =
        doc["errors"].as_array().unwrap().iter().map(|e| e["code"].as_i64().unwrap()).collect();
    use agent_ui::codes::*;
    assert_eq!(codes, [NOT_FOUND, UNKNOWN_BLOB, LIMIT, REFUSED]);
    assert!("run_queue".parse::<Surface>().is_ok() && "new_panel".parse::<Surface>().is_err());
}

#[test]
fn the_contract_text_covers_every_surface_method_and_code() {
    let text = agent_ui::revision().file("contract.md").unwrap();
    for surface in Surface::ALL {
        assert!(text.contains(&format!("`{surface}`")), "{surface}");
    }
    for method in Method::ALL {
        assert!(text.contains(&format!("`{method}`")), "{method}");
    }
    for code in ["-32020", "-32021", "-32022", "-32023"] {
        assert!(text.contains(code), "{code}");
    }
    assert!(text.contains(agent_ui::CONTRACT));
}

#[test]
fn questions_are_bounded_and_never_cross_with_approvals() {
    // `decision.answer` has exactly the access rules of `decision.resolve`:
    // both mutate, both sit on the decisions surface, neither is read-only.
    assert_eq!(Method::DecisionAnswer.read_only(), Method::DecisionResolve.read_only());
    assert!(!Method::DecisionAnswer.read_only());
    assert!(Surface::Decisions.methods().contains(&Method::DecisionAnswer));
    assert!(Surface::Decisions.methods().contains(&Method::DecisionResolve));

    DecisionQuestion { prompt: "Which branch?".into(), reason: None, choices: None }.check().unwrap();
    DecisionQuestion {
        prompt: "x".repeat(agent_ui::MAX_QUESTION_PROMPT),
        reason: Some("y".repeat(agent_ui::MAX_QUESTION_REASON)),
        choices: Some(vec!["z".repeat(agent_ui::MAX_QUESTION_CHOICE); agent_ui::MAX_QUESTION_CHOICES]),
    }
    .check()
    .unwrap();
    assert!(DecisionQuestion { prompt: " ".into(), reason: None, choices: None }.check().is_err());
    assert!(
        DecisionQuestion {
            prompt: "x".repeat(agent_ui::MAX_QUESTION_PROMPT + 1),
            reason: None,
            choices: None
        }
        .check()
        .is_err()
    );
    assert!(
        DecisionQuestion {
            prompt: "q".into(),
            reason: Some("r".repeat(agent_ui::MAX_QUESTION_REASON + 1)),
            choices: None
        }
        .check()
        .is_err()
    );
    assert!(
        DecisionQuestion {
            prompt: "q".into(),
            reason: None,
            choices: Some(vec!["c".into(); agent_ui::MAX_QUESTION_CHOICES + 1])
        }
        .check()
        .is_err()
    );
    for ok in ["answer".to_string(), "a\nb".to_string(), "x".repeat(agent_ui::MAX_ANSWER_TEXT)] {
        DecisionAnswer::Text { text: ok }.check().unwrap();
    }
    DecisionAnswer::Declined.check().unwrap();
    for bad in [String::new(), " \n\t".to_string(), "x".repeat(agent_ui::MAX_ANSWER_TEXT + 1)] {
        assert!(DecisionAnswer::Text { text: bad }.check().is_err());
    }

    let doc = methods_json();
    let defs = &doc["$defs"];
    let question = json!({"$ref": "#/$defs/decision_question"});
    assert!(validate(defs, &question, &json!({"prompt": "ok"})).is_ok());
    assert!(validate(defs, &question, &json!({"prompt": "x".repeat(2001)})).is_err());
    assert!(validate(defs, &question, &json!({"prompt": "q", "choices": vec!["a"; 6]})).is_err());
    let answer = json!({"$ref": "#/$defs/decision_answer"});
    assert!(validate(defs, &answer, &json!({"kind": "text", "text": "x"})).is_ok());
    assert!(validate(defs, &answer, &json!({"kind": "declined"})).is_ok());
    assert!(validate(defs, &answer, &json!({"kind": "text", "text": "x".repeat(4001)})).is_err());
    assert!(validate(defs, &answer, &json!({"kind": "other"})).is_err());
    let request: DecisionRequest =
        serde_json::from_value(json!({"id":"d1","uid":"n","tool":"t","args":{"kind":"inline","text":""}}))
            .unwrap();
    assert!(!request.is_question());
    let listed: DecisionList =
        serde_json::from_value(doc["methods"][5]["example"]["result"].clone()).unwrap();
    assert_eq!(listed.decisions.len(), 2);
    assert!(!listed.decisions[0].is_question());
    assert!(listed.decisions[1].is_question());
    let params: DecisionListParams = serde_json::from_value(json!({"typed_answers": true})).unwrap();
    assert!(params.typed_answers);
    assert_eq!(
        serde_json::to_value(DecisionListParams::default()).unwrap(),
        json!({}),
        "typed_answers is omitted when false"
    );
}

#[test]
fn methods_are_named_in_the_declaring_namespace() {
    assert_eq!(Method::HistoryPage.qualified("silk"), "silk.history.page");
    assert_eq!(Event::Decisions.qualified("silk"), "silk.decisions");
    assert_eq!(Method::from_qualified("silk", "silk.decision.resolve"), Some(Method::DecisionResolve));
    assert_eq!(Method::from_qualified("silk", "silk.decision.answer"), Some(Method::DecisionAnswer));
    assert_eq!(Method::from_qualified("other", "other.blob.get"), Some(Method::BlobGet));
    assert_eq!(Method::from_qualified("silk", "craie.blob.get"), None);
    assert_eq!(Method::from_qualified("silk", "silkhistory.page"), None);
    assert_eq!(Method::from_qualified("silk", "silk.graph.describe"), None);
}

/// *value* reads as `T` and writes back as itself.
fn round_trip<T: Serialize + DeserializeOwned>(value: &Value, what: &str) -> T {
    let typed: T = serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{what}: {e}\n{value:#}"));
    assert_eq!(&serde_json::to_value(&typed).unwrap(), value, "{what} does not write back as itself");
    typed
}

#[test]
fn every_example_reads_as_its_type_and_writes_back_as_itself() {
    let doc = methods_json();
    for row in doc["methods"].as_array().unwrap() {
        let name = row["name"].as_str().unwrap();
        let (params, result) = (&row["example"]["params"], &row["example"]["result"]);
        let method: Method = name.parse().unwrap();
        match method {
            Method::HistoryPage => {
                round_trip::<HistoryPageParams>(params, name);
                let page: HistoryPage = round_trip(result, name);
                page.check().unwrap();
            }
            Method::BlobGet => {
                round_trip::<BlobGet>(params, name).check().unwrap();
                let chunk: BlobChunk = round_trip(result, name);
                assert_eq!(chunk.bytes().unwrap(), b"line 9");
                assert!(chunk.last());
            }
            Method::BlobPut => {
                let piece: BlobPut = round_trip(params, name);
                assert_eq!(piece.bytes().unwrap(), b"line 9");
                round_trip::<BlobStored>(result, name);
            }
            Method::PromptSubmit => {
                round_trip::<PromptSubmit>(params, name);
                round_trip::<Submitted>(result, name);
            }
            Method::PromptCancel => {
                round_trip::<PromptCancel>(params, name);
                round_trip::<Ack>(result, name);
            }
            Method::DecisionList => {
                round_trip::<DecisionListParams>(params, name);
                round_trip::<DecisionList>(result, name);
            }
            Method::DecisionResolve => {
                round_trip::<DecisionResolve>(params, name);
                round_trip::<Ack>(result, name);
            }
            Method::DecisionAnswer => {
                let answer = params["answer"].clone();
                round_trip::<DecisionAnswerParams>(params, name);
                let parsed: DecisionAnswer = serde_json::from_value(answer).unwrap();
                assert_eq!(parsed, DecisionAnswer::Text { text: "release".into() });
                parsed.check().unwrap();
                round_trip::<Ack>(result, name);
            }
            Method::RunList => {
                round_trip::<RunListParams>(params, name);
                round_trip::<RunList>(result, name);
            }
            Method::RunAction => {
                round_trip::<RunActionParams>(params, name);
                round_trip::<Ack>(result, name);
            }
            Method::GrantList => {
                round_trip::<GrantListParams>(params, name);
                round_trip::<GrantList>(result, name);
            }
            Method::GrantSet => {
                round_trip::<GrantSet>(params, name);
                round_trip::<Ack>(result, name);
            }
            Method::AgentOptions => {
                round_trip::<AgentOptionsParams>(params, name);
                round_trip::<AgentOptions>(result, name);
            }
            Method::SessionTree => {
                round_trip::<SessionTreeParams>(params, name);
                round_trip::<SessionTree>(result, name);
            }
            Method::SessionEdit => {
                round_trip::<SessionEdit>(params, name);
                round_trip::<SessionEdited>(result, name);
            }
        }
    }
    round_trip::<DecisionsEvent>(&doc["events"][0]["example"], "decisions");
    let deltas: Vec<TranscriptDelta> =
        doc["stream"]["examples"].as_array().unwrap().iter().map(|v| round_trip(v, "stream")).collect();
    assert!(matches!(deltas[0], TranscriptDelta::Text(_)));
    assert!(matches!(deltas[1], TranscriptDelta::Event(TranscriptEvent::Entry { .. })));
    assert!(matches!(deltas[2], TranscriptDelta::Event(TranscriptEvent::Update { .. })));
}

#[test]
fn every_example_keeps_its_schema() {
    let doc = methods_json();
    let defs = &doc["$defs"];
    for row in doc["methods"].as_array().unwrap() {
        let name = row["name"].as_str().unwrap();
        check(defs, &row["params"], &row["example"]["params"], &format!("{name} params"));
        check(defs, &row["result"], &row["example"]["result"], &format!("{name} result"));
    }
    for event in doc["events"].as_array().unwrap() {
        check(defs, &event["payload"], &event["example"], "event");
    }
    for value in doc["stream"]["examples"].as_array().unwrap() {
        check(defs, &doc["stream"]["value"], value, "stream");
    }
    // The checker does refuse.
    let page = json!({"$ref": "#/$defs/history_page"});
    assert!(validate(defs, &page, &json!({"entries": []})).is_err());
    assert!(
        validate(defs, &json!({"$ref": "#/$defs/blob_get"}), &json!({"hash": "x", "offset": 0, "len": 1}))
            .is_err()
    );
    assert!(
        validate(
            defs,
            &json!({"$ref": "#/$defs/blob_get"}),
            &json!({"hash": "a".repeat(64), "offset": 0, "len": 262145})
        )
        .is_err()
    );
    let entries: Vec<Value> = (0..51)
        .map(|i| json!({"id": i.to_string(), "role": "user", "body": {"type": "notice", "text": ""}}))
        .collect();
    assert!(validate(defs, &page, &json!({"session": "s", "entries": entries})).is_err());
    assert!(
        validate(defs, &json!({"$ref": "#/$defs/content"}), &json!({"kind": "other", "text": ""})).is_err()
    );
}

fn check(defs: &Value, schema: &Value, value: &Value, what: &str) {
    if let Err(e) = validate(defs, schema, value) {
        panic!("{what}: {e}\n{value:#}");
    }
}

/// The subset of JSON Schema `methods.json` uses.
fn validate(defs: &Value, schema: &Value, value: &Value) -> Result<(), String> {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        let name = r.strip_prefix("#/$defs/").ok_or_else(|| format!("unsupported $ref {r}"))?;
        let target = defs.get(name).ok_or_else(|| format!("no $defs/{name}"))?;
        return validate(defs, target, value);
    }
    if let Some(cases) = schema.get("oneOf").and_then(Value::as_array) {
        let ok = cases.iter().filter(|c| validate(defs, c, value).is_ok()).count();
        return if ok == 1 { Ok(()) } else { Err(format!("{ok} oneOf cases match {value}")) };
    }
    if let Some(c) = schema.get("const")
        && c != value
    {
        return Err(format!("{value} is not {c}"));
    }
    if let Some(e) = schema.get("enum").and_then(Value::as_array)
        && !e.contains(value)
    {
        return Err(format!("{value} is not one of {e:?}"));
    }
    match schema.get("type").and_then(Value::as_str) {
        None => {}
        Some("string") => {
            let s = value.as_str().ok_or_else(|| format!("{value} is not a string"))?;
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && s.chars().count() as u64 > max
            {
                return Err(format!("a string over {max} characters"));
            }
            match schema.get("pattern").and_then(Value::as_str) {
                None => {}
                Some("^[0-9a-f]{64}$") => {
                    BlobHash::parse(s).map_err(|e| e.to_string())?;
                }
                Some(p) => return Err(format!("unsupported pattern {p}")),
            }
        }
        Some("integer") => {
            let n = value.as_i64().ok_or_else(|| format!("{value} is not an integer"))?;
            if schema.get("minimum").and_then(Value::as_i64).is_some_and(|m| n < m) {
                return Err(format!("{n} is under the minimum"));
            }
            if schema.get("maximum").and_then(Value::as_i64).is_some_and(|m| n > m) {
                return Err(format!("{n} is over the maximum"));
            }
        }
        Some("boolean") => {
            value.as_bool().ok_or_else(|| format!("{value} is not a boolean"))?;
        }
        Some("array") => {
            let items = value.as_array().ok_or_else(|| format!("{value} is not an array"))?;
            if schema.get("maxItems").and_then(Value::as_u64).is_some_and(|m| items.len() as u64 > m) {
                return Err(format!("{} items, over maxItems", items.len()));
            }
            for item in items {
                validate(defs, &schema["items"], item)?;
            }
        }
        Some("object") => {
            let map = value.as_object().ok_or_else(|| format!("{value} is not an object"))?;
            for key in schema["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap();
                if !map.contains_key(key) {
                    return Err(format!("missing {key:?}"));
                }
            }
            let props = schema["properties"].as_object().cloned().unwrap_or_default();
            for (key, item) in map {
                // Readers ignore unknown fields, but the examples use none.
                let sub = props.get(key).ok_or_else(|| format!("{key:?} is not in the schema"))?;
                validate(defs, sub, item)?;
            }
        }
        Some(t) => return Err(format!("unsupported type {t}")),
    }
    Ok(())
}

#[test]
fn a_body_over_four_kib_is_offloaded_with_a_utf8_safe_preview() {
    let hash = BlobHash::from_bytes([7; 32]);
    let small = "x".repeat(agent_ui::INLINE_LIMIT);
    assert_eq!(Content::for_text(&small, "text/plain", |_| unreachable!()), Content::inline(small.clone()));
    // One byte over, with a multi-byte character straddling the preview cut.
    let big = format!("{}é{}", "a".repeat(agent_ui::PREVIEW_BYTES - 1), "b".repeat(10));
    let mut stored = Vec::new();
    let content = Content::for_text(&big, "text/markdown", |bytes| {
        stored = bytes.to_vec();
        hash.clone()
    });
    assert_eq!(stored, big.as_bytes());
    let Content::Blob(blob) = &content else { panic!("{content:?}") };
    assert_eq!(blob.size, big.len() as u64);
    assert_eq!(blob.preview.len(), agent_ui::PREVIEW_BYTES - 1, "the cut falls before the split character");
    assert_eq!(blob.blob, hash);
    assert_eq!(content.shown(), blob.preview);
    content.check().unwrap();
    assert_eq!(agent_ui::preview_bytes(big.as_bytes()), blob.preview);
    let json = serde_json::to_value(&content).unwrap();
    assert_eq!(json["kind"], "blob");
    for key in ["preview", "size", "mime", "blob"] {
        assert!(json.get(key).is_some(), "{key}");
    }
    assert_eq!(Content::inline(big.clone()).check(), Err(Limit::InlineTooLarge { bytes: big.len() }));
}

#[test]
fn a_blob_hash_is_sixty_four_lowercase_hex_digits() {
    let good = "0123456789abcdef".repeat(4);
    assert_eq!(serde_json::from_value::<BlobHash>(json!(good)).unwrap().as_str(), good);
    for bad in ["", "abc", &"A".repeat(64), &"g".repeat(64), &"a".repeat(65)] {
        assert!(serde_json::from_value::<BlobHash>(json!(bad)).is_err(), "{bad}");
    }
    assert_eq!(BlobHash::from_bytes([0xab; 32]).as_str(), "ab".repeat(32));
}

fn entry(i: usize, content: Content) -> Entry {
    Entry {
        id: format!("e-{i}"),
        role: Role::Assistant,
        at: None,
        body: EntryBody::Message { content, citations: vec![] },
        pictures: vec![],
    }
}

#[test]
fn a_history_page_is_bounded() {
    let hash = BlobHash::from_bytes([1; 32]);
    let full = |n: usize| HistoryPage {
        session: "s".into(),
        entries: (0..n).map(|i| entry(i, Content::inline("hi"))).collect(),
        before: None,
    };
    full(agent_ui::MAX_PAGE_ENTRIES).check().unwrap();
    assert_eq!(full(51).check(), Err(Limit::TooManyEntries { entries: 51 }));
    // Fifty offloaded 1 MiB results move only their previews: under the cap.
    let offloaded = HistoryPage {
        session: "s".into(),
        entries: (0..50)
            .map(|i| entry(i, Content::for_text(&"z".repeat(1 << 20), "text/plain", |_| hash.clone())))
            .collect(),
        before: Some("c".into()),
    };
    offloaded.check().unwrap();
    let bytes = serde_json::to_vec(&offloaded).unwrap().len();
    assert!(bytes < 50 * (agent_ui::PREVIEW_BYTES + 512), "{bytes}");
    // A page whose inline bodies sum past 256 KiB is refused even though each
    // body is within 4 KiB.
    let heavy = HistoryPage {
        session: "s".into(),
        entries: (0..50).map(|i| entry(i, Content::inline("q".repeat(agent_ui::INLINE_LIMIT)))).collect(),
        before: None,
    };
    heavy.check().unwrap();
    let heavier = HistoryPage {
        entries: (0..50).map(|i| entry(i, Content::inline("\u{1}".repeat(agent_ui::INLINE_LIMIT)))).collect(),
        ..heavy
    };
    assert!(
        matches!(heavier.check(), Err(Limit::PageTooLarge { .. })),
        "escaped control bytes inflate the JSON"
    );
}

#[test]
fn a_mebibyte_blob_comes_back_byte_exact_in_bounded_chunks() {
    let blob: Vec<u8> = (0..(1u32 << 20) + 17).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let hash = BlobHash::from_bytes([9; 32]);
    let size = blob.len() as u64;
    let requests: Vec<BlobGet> = BlobGet::chunks(&hash, 0, size).collect();
    assert_eq!(requests.len(), 5);
    let mut out = Vec::new();
    for request in &requests {
        request.check().unwrap();
        let wire = serde_json::to_string(&request).unwrap();
        let request: BlobGet = serde_json::from_str(&wire).unwrap();
        let end = (request.offset + request.len).min(size) as usize;
        let chunk =
            BlobChunk::new(request.hash.clone(), request.offset, size, &blob[request.offset as usize..end]);
        chunk.check().unwrap();
        let chunk: BlobChunk = serde_json::from_str(&serde_json::to_string(&chunk).unwrap()).unwrap();
        assert_eq!(chunk.offset as usize, out.len());
        out.extend(chunk.bytes().unwrap());
        assert_eq!(chunk.last(), out.len() == blob.len());
    }
    assert_eq!(out, blob);
    let over = BlobGet { hash: hash.clone(), offset: 0, len: agent_ui::MAX_BLOB_CHUNK + 1 };
    assert_eq!(over.check(), Err(Limit::ChunkTooLarge { bytes: agent_ui::MAX_BLOB_CHUNK + 1 }));
    assert_eq!(BlobGet { len: 0, ..over }.check(), Err(Limit::EmptyChunk));
    let mut lying = BlobChunk::new(hash, 0, 3, b"abc");
    lying.len = 4;
    assert_eq!(lying.check(), Err(Limit::BadChunkData));
}

#[test]
fn an_upload_goes_in_bounded_pieces() {
    let bytes: Vec<u8> = (0..600_000u32).map(|n| (n % 251) as u8).collect();
    let mut back = Vec::new();
    while back.len() < bytes.len() {
        let piece = BlobPut::piece("u", "image/png", &bytes, back.len() as u64);
        back.extend(piece.bytes().unwrap());
    }
    assert_eq!(back, bytes);
    let piece = BlobPut::piece("u", "image/png", &bytes, 0);
    let huge = BlobPut { size: agent_ui::MAX_PICTURE_BYTES + 1, ..piece.clone() };
    assert!(matches!(huge.bytes(), Err(Limit::PictureTooLarge { .. })));
    assert_eq!(BlobPut { size: 10, ..piece.clone() }.bytes(), Err(Limit::BadChunkData));
    assert_eq!(BlobPut { data: String::new(), ..piece }.bytes(), Err(Limit::EmptyChunk));
}

#[test]
fn text_deltas_concatenate_byte_exact() {
    let produced = "héllo wörld, ✓ done\n".repeat(500);
    let deltas: Vec<String> = produced
        .char_indices()
        .map(|(i, _)| i)
        .step_by(7)
        .chain([produced.len()])
        .collect::<Vec<_>>()
        .windows(2)
        .map(|w| serde_json::to_string(&TranscriptDelta::Text(produced[w[0]..w[1]].to_string())).unwrap())
        .collect();
    let mut seen = String::new();
    for wire in deltas {
        match serde_json::from_str::<TranscriptDelta>(&wire).unwrap() {
            TranscriptDelta::Text(t) => seen.push_str(&t),
            TranscriptDelta::Event(e) => panic!("{e:?}"),
        }
    }
    assert_eq!(seen, produced);
}

#[test]
fn unknown_fields_are_ignored() {
    let row: GrantSet =
        serde_json::from_value(json!({"id": "g", "enabled": true, "added_in_1_1": 3})).unwrap();
    assert_eq!(row, GrantSet { id: "g".into(), enabled: true, uid: None });
}

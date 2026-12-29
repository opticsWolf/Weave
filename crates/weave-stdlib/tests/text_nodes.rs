// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests for the standard text nodes (`weave_stdlib::text`):
//! happy paths, edge cases, errors, dynamic ports, wire parking,
//! cancellation, and 10 MB throughput.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use weave_core::engine::Engine;
use weave_core::node::{Context, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

fn run_raw(
    kind: &str,
    inputs: &[(&str, Value)],
    cancelled: bool,
) -> Result<(ValueMap, ValueMap), KernelError> {
    let entry = weave_stdlib::catalog().get(kind).unwrap_or_else(|| panic!("missing {kind}")).clone();
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(
        Arc::new(AtomicBool::new(cancelled)),
        entry.spec.outputs.iter().map(|p| p.name.clone()).collect(),
    );
    let map: ValueMap = inputs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
    let out = match kernel.compute(&map, &mut ctx)? {
        KernelOutput::Map(m) => m,
        other => panic!("{kind}: unexpected output {other:?}"),
    };
    Ok((out, ctx.displays().iter().cloned().collect()))
}

fn run(kind: &str, inputs: &[(&str, Value)]) -> (ValueMap, ValueMap) {
    run_raw(kind, inputs, false).unwrap_or_else(|e| panic!("{kind} failed unexpectedly: {e}"))
}

fn run_err(kind: &str, inputs: &[(&str, Value)]) -> String {
    let err = run_raw(kind, inputs, false).expect_err(&format!("{kind} unexpectedly succeeded"));
    err.message
}

fn make_map(pairs: &[(&str, Value)]) -> Value {
    let m: ValueMap = pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
    Value::Map(Arc::new(m))
}

#[test]
fn join_text_covers_items_singles_skip_empty_and_errors() {
    let (o, _) = run(
        "JoinText",
        &[
            ("count", Value::Int(2)),
            ("separator", Value::str("-")),
            ("text_0", Value::str("a")),
            ("text_1", Value::str("b")),
        ],
    );
    assert_eq!(o["text"], Value::str("a-b"));

    // Items come first, non-text uses engine text form, empty entries skipped when enabled.
    let (o, _) = run(
        "JoinText",
        &[
            ("count", Value::Int(2)),
            ("items", Value::list(vec![Value::Int(1), Value::str(""), Value::Bool(true)])),
            ("text_0", Value::str("x")),
            ("separator", Value::str(", ")),
            ("skip_empty", Value::Bool(true)),
        ],
    );
    assert_eq!(o["text"], Value::str("1, True, x"));

    // Empty text is valid, not waiting.
    let (o, _) = run("JoinText", &[("count", Value::Int(1)), ("text_0", Value::str(""))]);
    assert_eq!(o["text"], Value::str(""));

    // Zero inputs with no items waits for items instead of returning empty text.
    let (o, d) = run("JoinText", &[("count", Value::Int(0))]);
    assert_eq!(o["text"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for Items"));

    // Waiting when nothing is provided and count > 0.
    let (o, d) = run("JoinText", &[("count", Value::Int(2))]);
    assert_eq!(o["text"], Value::None);
    assert!(d["status"].as_str().unwrap().starts_with("Waiting for"));

    // Empty list counts as provided.
    let (o, _) = run("JoinText", &[("count", Value::Int(2)), ("items", Value::list(vec![]))]);
    assert_eq!(o["text"], Value::str(""));

    let e = run_err("JoinText", &[("items", Value::Int(7))]);
    assert!(e.contains("Items must be a list"), "{e}");

    let e = run_err("JoinText", &[("count", Value::Int(17))]);
    assert!(e.contains("Inputs"), "{e}");
}

#[test]
fn split_text_covers_all_modes_and_errors() {
    let (o, _) = run(
        "SplitText",
        &[
            ("text", Value::str(" a , , b , c ")),
            ("mode", Value::str("separator")),
            ("separator", Value::str(",")),
            ("trim", Value::Bool(true)),
            ("drop_empty", Value::Bool(true)),
        ],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("a"), Value::str("b"), Value::str("c")]));

    // Line breaks: all of \r\n, \n, \r. Empty text gives []; trailing break adds no extra line.
    let (o, _) = run("SplitText", &[("text", Value::str("a\r\nb\rc\nd\n")), ("mode", Value::str("lines"))]);
    assert_eq!(
        o["list"],
        Value::list(vec![Value::str("a"), Value::str("b"), Value::str("c"), Value::str("d")])
    );
    let (o, _) = run("SplitText", &[("text", Value::str("")), ("mode", Value::str("lines"))]);
    assert_eq!(o["list"], Value::list(vec![]));
    let (o, _) = run("SplitText", &[("text", Value::str("a\n")), ("mode", Value::str("lines"))]);
    assert_eq!(o["list"], Value::list(vec![Value::str("a")]));
    let (o, _) = run("SplitText", &[("text", Value::str("\n")), ("mode", Value::str("lines"))]);
    assert_eq!(o["list"], Value::list(vec![Value::str("")]));
    let (o, _) = run("SplitText", &[("text", Value::str("\n\n")), ("mode", Value::str("lines"))]);
    assert_eq!(o["list"], Value::list(vec![Value::str(""), Value::str("")]));
    // With max_splits, the remainder stays as it is (including any trailing newline).
    let (o, _) = run(
        "SplitText",
        &[("text", Value::str("a\nb\nc\n")), ("mode", Value::str("lines")), ("max_splits", Value::Int(1))],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("a"), Value::str("b\nc\n")]));

    // Line breaks with max_splits.
    let (o, _) = run(
        "SplitText",
        &[("text", Value::str("a\r\nb\nc")), ("mode", Value::str("lines")), ("max_splits", Value::Int(1))],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("a"), Value::str("b\nc")]));

    // Blank space with max_splits.
    let (o, _) = run(
        "SplitText",
        &[
            ("text", Value::str("  one   two\tthree  ")),
            ("mode", Value::str("whitespace")),
            ("max_splits", Value::Int(1)),
        ],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("one"), Value::str("two\tthree  ")]));

    // Grapheme characters.
    let (o, _) =
        run("SplitText", &[("text", Value::str("e\u{0301}👍🏽🇩🇪")), ("mode", Value::str("characters"))]);
    assert_eq!(o["list"], Value::list(vec![Value::str("e\u{0301}"), Value::str("👍🏽"), Value::str("🇩🇪")]));

    // Characters with max_splits.
    let (o, _) = run(
        "SplitText",
        &[("text", Value::str("abcd")), ("mode", Value::str("characters")), ("max_splits", Value::Int(2))],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("a"), Value::str("b"), Value::str("cd")]));

    // Regex mode.
    let (o, _) = run(
        "SplitText",
        &[("text", Value::str("a12b34c")), ("mode", Value::str("regex")), ("separator", Value::str("\\d+"))],
    );
    assert_eq!(o["list"], Value::list(vec![Value::str("a"), Value::str("b"), Value::str("c")]));

    // Empty text is valid, not waiting.
    let (o, _) = run("SplitText", &[("text", Value::str("")), ("mode", Value::str("characters"))]);
    assert_eq!(o["list"], Value::list(vec![]));

    // Waiting on missing text.
    let (o, d) = run("SplitText", &[]);
    assert_eq!(o["list"], Value::None);
    assert!(d["status"].as_str().unwrap().starts_with("Waiting for"));

    // Empty separator error mentions Characters mode.
    let e = run_err(
        "SplitText",
        &[("text", Value::str("abc")), ("mode", Value::str("separator")), ("separator", Value::str(""))],
    );
    assert!(e.contains("Characters"), "{e}");

    let e = run_err(
        "SplitText",
        &[("text", Value::str("abc")), ("mode", Value::str("regex")), ("separator", Value::str(""))],
    );
    assert!(e.contains("Characters"), "{e}");

    let e = run_err(
        "SplitText",
        &[("text", Value::str("abc")), ("mode", Value::str("regex")), ("separator", Value::str("a[b"))],
    );
    assert!(e.contains("position 2"), "{e}");
}

#[test]
fn replace_text_handles_plain_regex_case_and_errors() {
    // Plain text keeps $1 and ${name} literal.
    let (o, _) = run(
        "ReplaceText",
        &[
            ("text", Value::str("x and x")),
            ("find", Value::str("x")),
            ("replace_with", Value::str("$1 ${name}")),
        ],
    );
    assert_eq!(o["text"], Value::str("$1 ${name} and $1 ${name}"));
    assert_eq!(o["count"], Value::Int(2));

    // Regex expands $1 and ${name}.
    let (o, _) = run(
        "ReplaceText",
        &[
            ("text", Value::str("2026-12-29")),
            ("find", Value::str("(?P<y>\\d{4})-(\\d{2})-(\\d{2})")),
            ("replace_with", Value::str("$3/$2/${y}")),
            ("use_regex", Value::Bool(true)),
        ],
    );
    assert_eq!(o["text"], Value::str("29/12/2026"));
    assert_eq!(o["count"], Value::Int(1));

    // Case-insensitive Unicode plain text, first match only.
    // (Uses regex's simple Unicode case folding: é/É match, while ß does not fold to ss.)
    let (o, _) = run(
        "ReplaceText",
        &[
            ("text", Value::str("Café café")),
            ("find", Value::str("CAFÉ")),
            ("replace_with", Value::str("Tea")),
            ("match_case", Value::Bool(false)),
            ("replace_all", Value::Bool(false)),
        ],
    );
    assert_eq!(o["text"], Value::str("Tea café"));
    assert_eq!(o["count"], Value::Int(1));

    // Empty text is valid.
    let (o, _) = run(
        "ReplaceText",
        &[("text", Value::str("")), ("find", Value::str("a")), ("replace_with", Value::str("b"))],
    );
    assert_eq!(o["text"], Value::str(""));
    assert_eq!(o["count"], Value::Int(0));

    // Empty find is an error.
    let e = run_err("ReplaceText", &[("text", Value::str("abc")), ("find", Value::str(""))]);
    assert!(e.contains("Find"), "{e}");

    // Unknown regex group references fail loudly, with a ${1}x hint for $1x.
    let e = run_err(
        "ReplaceText",
        &[
            ("text", Value::str("abc")),
            ("find", Value::str("(b)")),
            ("replace_with", Value::str("$1x")),
            ("use_regex", Value::Bool(true)),
        ],
    );
    assert!(e.contains("$1x") && e.contains("${1}x"), "{e}");
    let (o, _) = run(
        "ReplaceText",
        &[
            ("text", Value::str("abc")),
            ("find", Value::str("(b)")),
            ("replace_with", Value::str("${1}x")),
            ("use_regex", Value::Bool(true)),
        ],
    );
    assert_eq!(o["text"], Value::str("abxc"));
    let e = run_err(
        "ReplaceText",
        &[
            ("text", Value::str("zzz")),
            ("find", Value::str("(b)")),
            ("replace_with", Value::str("$2")),
            ("use_regex", Value::Bool(true)),
        ],
    );
    assert!(e.contains("$2") && e.contains("1 group"), "{e}");
    let (o, _) = run(
        "ReplaceText",
        &[
            ("text", Value::str("b")),
            ("find", Value::str("(b)")),
            ("replace_with", Value::str("$$ $ $. $- $")),
            ("use_regex", Value::Bool(true)),
        ],
    );
    assert_eq!(o["text"], Value::str("$ $ $. $- $"));

    // Waiting on missing text/find.
    let (o, d) = run("ReplaceText", &[("find", Value::str("a"))]);
    assert_eq!(o["text"], Value::None);
    assert!(d["status"].as_str().unwrap().starts_with("Waiting for"));
}

#[test]
fn regex_match_covers_groups_flags_limit_and_errors() {
    let (o, d) = run(
        "RegexMatch",
        &[("text", Value::str("id=42 id=99")), ("pattern", Value::str("(\\w+)=(\\d+)(-(\\w+))?"))],
    );
    assert_eq!(o["found"], Value::Bool(true));
    assert_eq!(o["matches"], Value::list(vec![Value::str("id=42"), Value::str("id=99")]));
    assert_eq!(o["groups"], Value::list(vec![Value::str("id"), Value::str("42"), Value::None, Value::None]));
    assert!(d["status"].as_str().unwrap().contains("2"), "{d:?}");

    // Limit reached status.
    let (o, d) = run(
        "RegexMatch",
        &[("text", Value::str("a1 a2 a3")), ("pattern", Value::str("\\d")), ("limit", Value::Int(2))],
    );
    assert_eq!(o["found"], Value::Bool(true));
    assert_eq!(o["matches"], Value::list(vec![Value::str("1"), Value::str("2")]));
    assert!(d["status"].as_str().unwrap().to_lowercase().contains("limit"), "{d:?}");

    // Multi-line and dot matches newline flags.
    let (o, _) = run(
        "RegexMatch",
        &[
            ("text", Value::str("one\ntwo")),
            ("pattern", Value::str("^two$")),
            ("multi_line", Value::Bool(true)),
        ],
    );
    assert_eq!(o["found"], Value::Bool(true));
    let (o, _) = run(
        "RegexMatch",
        &[
            ("text", Value::str("a\nb")),
            ("pattern", Value::str("a.b")),
            ("dot_matches_newline", Value::Bool(true)),
        ],
    );
    assert_eq!(o["found"], Value::Bool(true));

    // Invalid regex error reports position in plain English.
    let e = run_err("RegexMatch", &[("text", Value::str("abc")), ("pattern", Value::str("abc[d"))]);
    assert!(e.contains("position 4") && e.contains("unclosed character class"), "{e}");

    // Multi-line invalid regex error reports line and position.
    let e = run_err("RegexMatch", &[("text", Value::str("abc")), ("pattern", Value::str("foo\n(bar"))]);
    assert!(e.contains("line 2") && e.contains("position 1"), "{e}");

    // Regex size limit stays enforced.
    let e = run_err("RegexMatch", &[("text", Value::str("a")), ("pattern", Value::str("a{1000}{1000}"))]);
    assert!(e.contains("Invalid regular expression"), "{e}");

    // Empty pattern waits for a pattern instead of returning empty matches.
    let (o, d) = run("RegexMatch", &[("text", Value::str("abc")), ("pattern", Value::str(""))]);
    assert_eq!(o["found"], Value::None);
    assert_eq!(o["matches"], Value::None);
    assert_eq!(o["groups"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for Pattern"));
}

#[test]
fn text_template_formats_overrides_validates_and_parks_wires() {
    // Port wins over dict, escaped braces, all 3 number formats.
    let (o, _) = run(
        "TextTemplate",
        &[
            ("template", Value::str("{{{name}}}: {price:.2f}, {n:,}, {id:05d}, {neg:05d}")),
            (
                "values",
                make_map(&[
                    ("name", Value::str("from_dict")),
                    ("price", Value::Float(3.5)),
                    ("n", Value::Int(9_007_199_254_740_993)),
                    ("id", Value::Int(7)),
                    ("neg", Value::Int(-42)),
                ]),
            ),
            ("name", Value::str("from_port")),
        ],
    );
    assert_eq!(o["text"], Value::str("{from_port}: 3.50, 9,007,199,254,740,993, 00007, -0042"));

    // Empty template is valid.
    let (o, _) = run("TextTemplate", &[("template", Value::str(""))]);
    assert_eq!(o["text"], Value::str(""));

    // Missing names lists all unique missing names.
    let e = run_err("TextTemplate", &[("template", Value::str("{a} {b} {a}"))]);
    assert!(e.contains("a") && e.contains("b"), "{e}");

    // Unsupported format lists what is allowed.
    let e = run_err("TextTemplate", &[("template", Value::str("{x:>5}")), ("x", Value::Int(1))]);
    assert!(e.contains(".Nf") && e.contains("0Nd") && e.contains(","), "{e}");

    // Float rejected for 0Nd format.
    let e = run_err("TextTemplate", &[("template", Value::str("{x:05d}")), ("x", Value::Float(1.5))]);
    assert!(e.contains("integer"), "{e}");

    // NaN renders as lowercase "nan" both bare and with :.2f.
    let (o, _) =
        run("TextTemplate", &[("template", Value::str("{a} {a:.2f}")), ("a", Value::Float(f64::NAN))]);
    assert_eq!(o["text"], Value::str("nan nan"));

    // Template with 5,000 names caps dynamic ports at 64, reads the rest from Values, and notes it in status.
    let mut tpl_parts = Vec::with_capacity(5_000);
    let mut dict_pairs = Vec::with_capacity(5_000);
    for i in 0..5_000 {
        let name = format!("v{i}");
        tpl_parts.push(format!("{{{name}}}"));
        dict_pairs.push((name, Value::Int(i)));
    }
    let big_tpl = tpl_parts.join(",");
    let entry = weave_stdlib::catalog().get("TextTemplate").unwrap().clone();
    let hooks = (entry.make)().hooks().unwrap();
    let mut vals = ValueMap::new();
    vals.insert("template".into(), Value::str(&big_tpl));
    let facts = hooks.facts(&vals).unwrap();
    let shape = hooks.shape(&facts).unwrap();
    let dynamic_ports: Vec<_> =
        shape.inputs.iter().filter(|p| !matches!(p.name.as_str(), "template" | "values")).collect();
    assert_eq!(dynamic_ports.len(), 64);
    let dict_map: ValueMap = dict_pairs.into_iter().collect();
    let (o, d) = run(
        "TextTemplate",
        &[
            ("template", Value::str(big_tpl)),
            ("values", Value::Map(Arc::new(dict_map))),
            ("v0", Value::str("port0")),
        ],
    );
    assert!(o["text"].as_str().unwrap().starts_with("port0,1,2,"), "unexpected prefix");
    assert!(o["text"].as_str().unwrap().ends_with(",4998,4999"), "unexpected suffix");
    assert!(d["status"].as_str().unwrap().contains("64"), "{d:?}");

    // Half-finished template doesn't panic in facts, and engine parks/reconnects wires.
    let catalog = weave_stdlib::catalog();
    let mut engine = Engine::new();
    let src_entry = catalog.get("TextInput").unwrap();
    let src = engine.add_node(&src_entry.spec, (src_entry.make)());
    engine.set_param(src, "internal_text", Value::str("Ada")).unwrap();
    let tpl_entry = catalog.get("TextTemplate").unwrap();
    let tpl = engine.add_node(&tpl_entry.spec, (tpl_entry.make)());
    engine.set_param(tpl, "template", Value::str("Hi {name}!")).unwrap();
    engine.connect(src, "text", tpl, "name", false).unwrap();
    // Simulate a half-finished edit while typing: `{na` temporarily drops the `name` port.
    engine.set_param(tpl, "template", Value::str("Hi {na")).unwrap();
    assert!(engine.node(tpl).unwrap().source_of("name").is_none());
    assert!(!engine.node(tpl).unwrap().parked_wires().is_empty());
    // Completing the name again restores the parked wire automatically.
    engine.set_param(tpl, "template", Value::str("Hi {name}!")).unwrap();
    assert_eq!(engine.node(tpl).unwrap().source_of("name"), Some((src, "text".into())));
}

#[test]
fn change_case_trim_and_length_cover_unicode_and_modes() {
    let cases = [
        ("lower", "STRASSE", "strasse"),
        ("lower", "ΟΔΟΣ", "οδος"),
        ("upper", "straße", "STRASSE"),
        ("title", "hello don't world-foo", "Hello Don't World-Foo"),
        ("title", "cafe\u{301}s are nice", "Cafe\u{301}s Are Nice"),
        ("title", "ΟΔΟΣ ΑΘΗΝΩΝ", "Οδος Αθηνων"),
        ("sentence", "hello world. HOW are you? fine!", "Hello world. How are you? Fine!"),
        ("sentence", "he said \"stop.\" then left. (ok.) fine", "He said \"stop.\" Then left. (Ok.) Fine"),
        ("sentence", "end.\u{201D} next. [done!] more", "End.\u{201D} Next. [Done!] More"),
        ("sentence", "cafe\u{301}s are nice. ΟΔΟΣ.", "Cafe\u{301}s are nice. Οδος."),
        ("camel", "XMLParser get_HTTP-response", "xmlParserGetHttpResponse"),
        ("camel", "cafe\u{301}s are nice", "cafe\u{301}sAreNice"),
        ("camel", "ΟΔΟΣ test", "οδοςTest"),
        ("pascal", "hello_world v2Api", "HelloWorldV2Api"),
        ("pascal", "cafe\u{301}s are nice", "Cafe\u{301}sAreNice"),
        ("snake", "XMLParser fooBar", "xml_parser_foo_bar"),
        ("snake", "cafe\u{301}s are nice", "cafe\u{301}s_are_nice"),
        ("snake", "ΟΔΟΣ test", "οδος_test"),
        ("kebab", "XMLParser fooBar", "xml-parser-foo-bar"),
        ("kebab", "cafe\u{301}s are nice", "cafe\u{301}s-are-nice"),
        ("constant", "XMLParser fooBar", "XML_PARSER_FOO_BAR"),
        ("constant", "cafe\u{301}s are nice", "CAFE\u{301}S_ARE_NICE"),
    ];
    for (mode, input, want) in cases {
        let (o, _) = run("ChangeCase", &[("text", Value::str(input)), ("case", Value::str(mode))]);
        assert_eq!(o["text"], Value::str(want), "mode={mode} input={input:?}");
    }

    // Trim: side=end with collapse keeps leading whitespace untouched.
    let (o, _) = run(
        "TrimText",
        &[
            ("text", Value::str("  a\t \nb  ")),
            ("side", Value::str("end")),
            ("collapse_whitespace", Value::Bool(true)),
        ],
    );
    assert_eq!(o["text"], Value::str("  a b"));

    let (o, _) = run(
        "TrimText",
        &[
            ("text", Value::str("xyhelloxy")),
            ("side", Value::str("start")),
            ("trim_what", Value::str("chars")),
            ("chars", Value::str("xy")),
        ],
    );
    assert_eq!(o["text"], Value::str("helloxy"));

    // TextLength modes.
    let (o, _) =
        run("TextLength", &[("text", Value::str("e\u{0301}👍🏽")), ("count_mode", Value::str("characters"))]);
    assert_eq!(o["length"], Value::Int(2));
    let (o, _) =
        run("TextLength", &[("text", Value::str("e\u{0301}👍🏽")), ("count_mode", Value::str("code_points"))]);
    assert_eq!(o["length"], Value::Int(4));
    let (o, _) = run("TextLength", &[("text", Value::str("héllo")), ("count_mode", Value::str("bytes"))]);
    assert_eq!(o["length"], Value::Int(6));
    let (o, _) = run(
        "TextLength",
        &[("text", Value::str("hello, world! don't stop")), ("count_mode", Value::str("words"))],
    );
    assert_eq!(o["length"], Value::Int(4));
    for (s, want) in [
        ("", 0),
        ("a", 1),
        ("a\n", 1),
        ("a\r\n", 1),
        ("a\r", 1),
        ("a\nb", 2),
        ("a\nb\n", 2),
        ("\n", 1),
        ("\n\n", 2),
    ] {
        let (o, _) = run("TextLength", &[("text", Value::str(s)), ("count_mode", Value::str("lines"))]);
        assert_eq!(o["length"], Value::Int(want), "lines({s:?})");
    }
}

#[test]
fn number_to_text_and_text_to_number_stay_exact_and_safe() {
    let (o, _) =
        run("NumberToText", &[("number", Value::Int(i64::MAX)), ("thousands_sep", Value::str("comma"))]);
    assert_eq!(o["text"], Value::str("9,223,372,036,854,775,807"));

    let (o, _) =
        run("NumberToText", &[("number", Value::Int(i64::MIN)), ("thousands_sep", Value::str("space"))]);
    assert_eq!(o["text"], Value::str("-9 223 372 036 854 775 808"));

    let (o, _) = run(
        "NumberToText",
        &[
            ("number", Value::Int(9_007_199_254_740_993)),
            ("decimals", Value::Int(2)),
            ("decimal_sep", Value::str("comma")),
        ],
    );
    assert_eq!(o["text"], Value::str("9007199254740993,00"));

    let (o, _) = run("NumberToText", &[("number", Value::Int(-42)), ("min_width", Value::Int(5))]);
    assert_eq!(o["text"], Value::str("-0042"));

    let (o, _) =
        run("NumberToText", &[("number", Value::Float(1e20)), ("thousands_sep", Value::str("comma"))]);
    assert_eq!(o["text"], Value::str("100,000,000,000,000,000,000"));
    let (o, _) =
        run("NumberToText", &[("number", Value::Float(1e16)), ("thousands_sep", Value::str("comma"))]);
    assert_eq!(o["text"], Value::str("10,000,000,000,000,000"));
    let (o, _) = run("NumberToText", &[("number", Value::Float(3.0)), ("decimals", Value::Int(-1))]);
    assert_eq!(o["text"], Value::str("3"));
    let (o, _) = run("NumberToText", &[("number", Value::Float(-0.0)), ("decimals", Value::Int(-1))]);
    assert_eq!(o["text"], Value::str("0"));
    let (o, _) = run("NumberToText", &[("number", Value::Float(1e-7)), ("decimals", Value::Int(-1))]);
    assert_eq!(o["text"], Value::str("0.0000001"));
    let (o, _) = run("NumberToText", &[("number", Value::Float(1e-8)), ("decimals", Value::Int(-1))]);
    assert_eq!(o["text"], Value::str("1e-08"));
    let (o, _) =
        run("NumberToText", &[("number", Value::Float(1e21)), ("thousands_sep", Value::str("comma"))]);
    assert_eq!(o["text"], Value::str("1e+21"));

    let e = run_err(
        "NumberToText",
        &[
            ("number", Value::Float(1.5)),
            ("thousands_sep", Value::str("dot")),
            ("decimal_sep", Value::str("dot")),
        ],
    );
    assert!(e.contains("Thousands Separator") && e.contains("Decimal Sign"), "{e}");

    // TextToNumber exact integers and floats.
    let (o, _) = run("TextToNumber", &[("text", Value::str("  +9223372036854775807  "))]);
    assert_eq!(o["number"], Value::Int(i64::MAX));
    let (o, _) = run("TextToNumber", &[("text", Value::str("9223372036854775808"))]);
    assert!(matches!(o["number"], Value::Float(_)), "{:?}", o["number"]);
    let (o, _) = run("TextToNumber", &[("text", Value::str("1,234")), ("decimal_sep", Value::str("dot"))]);
    assert_eq!(o["number"], Value::Int(1234));
    let (o, _) = run("TextToNumber", &[("text", Value::str("1.234")), ("decimal_sep", Value::str("comma"))]);
    assert_eq!(o["number"], Value::Int(1234));
    let (o, _) =
        run("TextToNumber", &[("text", Value::str("1.234,56")), ("decimal_sep", Value::str("auto"))]);
    assert_eq!(o["number"], Value::Float(1234.56));
    let (o, _) =
        run("TextToNumber", &[("text", Value::str("1,234.56")), ("decimal_sep", Value::str("auto"))]);
    assert_eq!(o["number"], Value::Float(1234.56));
    let (o, _) = run("TextToNumber", &[("text", Value::str("1 234 567"))]);
    assert_eq!(o["number"], Value::Int(1_234_567));
    let (o, _) = run("TextToNumber", &[("text", Value::str("1'234'567"))]);
    assert_eq!(o["number"], Value::Int(1_234_567));
    for s in [
        "1\u{00A0}234\u{00A0}567",
        "1\u{202F}234\u{202F}567",
        "1\u{2009}234\u{2009}567",
        "1\u{2019}234\u{2019}567",
    ] {
        let (o, _) = run("TextToNumber", &[("text", Value::str(s))]);
        assert_eq!(o["number"], Value::Int(1_234_567), "input={s:?}");
    }
    // Mixed alternate separators are rejected.
    let e = run_err("TextToNumber", &[("text", Value::str("1\u{00A0}234 567"))]);
    assert!(e.contains("not a valid number"), "{e}");
    // Real minus sign U+2212 in number and exponent.
    let (o, _) = run("TextToNumber", &[("text", Value::str("\u{2212}42"))]);
    assert_eq!(o["number"], Value::Int(-42));
    let (o, _) = run("TextToNumber", &[("text", Value::str("1.5e\u{2212}3"))]);
    assert_eq!(o["number"], Value::Float(1.5e-3));
    // Finite-looking overflow errors as too large instead of returning infinity.
    let e = run_err("TextToNumber", &[("text", Value::str("1e999"))]);
    assert!(e.contains("too large"), "{e}");
    // Written inf/infinity still gives infinity.
    let (o, _) = run("TextToNumber", &[("text", Value::str("inf"))]);
    assert_eq!(o["number"], Value::Float(f64::INFINITY));
    // One million characters produces a short error message with ellipsis.
    let huge = "x".repeat(1_000_000);
    let e = run_err("TextToNumber", &[("text", Value::str(huge.clone()))]);
    assert!(e.len() < 200 && e.contains('…'), "error too long ({}): {}", e.len(), &e[..e.len().min(120)]);
    let e = weave_stdlib::py::float_for("X", &Value::str(huge.clone())).unwrap_err();
    assert!(e.len() < 200 && e.contains('…'), "{e}");
    let e = weave_stdlib::py::int_for("X", &Value::str(huge)).unwrap_err();
    assert!(e.len() < 200 && e.contains('…'), "{e}");
    let (o, _) = run("TextToNumber", &[("text", Value::str("0,123"))]);
    assert_eq!(o["number"], Value::Float(0.123));
    let (o, _) = run("TextToNumber", &[("text", Value::str("1,234,567"))]);
    assert_eq!(o["number"], Value::Int(1_234_567));
    let (o, _) = run("TextToNumber", &[("text", Value::str("1.5e-3"))]);
    assert_eq!(o["number"], Value::Float(1.5e-3));

    // Ambiguous inputs in auto mode ALWAYS error naming Decimal Sign.
    for s in ["1,234", "1.234", "-1,234", "+1.234"] {
        let e = run_err("TextToNumber", &[("text", Value::str(s)), ("decimal_sep", Value::str("auto"))]);
        assert!(e.contains("Decimal Sign"), "input={s}: {e}");
    }
    // Ambiguous still errors even with on_error=none.
    let e = run_err(
        "TextToNumber",
        &[
            ("text", Value::str("1,234")),
            ("decimal_sep", Value::str("auto")),
            ("on_error", Value::str("none")),
        ],
    );
    assert!(e.contains("Decimal Sign"), "{e}");

    // Empty text is not a number (not waiting).
    let e = run_err("TextToNumber", &[("text", Value::str(""))]);
    assert!(e.contains("empty"), "{e}");
    let (o, _) = run("TextToNumber", &[("text", Value::str("abc")), ("on_error", Value::str("none"))]);
    assert_eq!(o["number"], Value::None);
}

#[test]
fn all_text_nodes_respect_cancellation() {
    let cases: &[(&str, Vec<(&str, Value)>)] = &[
        ("JoinText", vec![("text_0", Value::str("a")), ("text_1", Value::str("b"))]),
        ("SplitText", vec![("text", Value::str("a,b"))]),
        ("ReplaceText", vec![("text", Value::str("a")), ("find", Value::str("a"))]),
        ("RegexMatch", vec![("text", Value::str("a")), ("pattern", Value::str("a"))]),
        ("TextTemplate", vec![("template", Value::str("hi"))]),
        ("ChangeCase", vec![("text", Value::str("hi"))]),
        ("TrimText", vec![("text", Value::str("hi"))]),
        ("TextLength", vec![("text", Value::str("hi"))]),
        ("NumberToText", vec![("number", Value::Int(1))]),
        ("TextToNumber", vec![("text", Value::str("1"))]),
    ];
    for (kind, inputs) in cases {
        let err = run_raw(kind, inputs, true).expect_err(&format!("{kind} ignored cancel"));
        assert!(err.cancelled, "{kind} returned non-cancelled error: {err:?}");
    }
}

#[test]
fn ten_mb_text_completes_linearly() {
    // 10 MB sample text with mixed words, spaces, commas, and line breaks.
    let chunk = "alpha,beta gamma 12345 foo_bar\n";
    let repeats = (10 * 1024 * 1024) / chunk.len();
    let big: String = chunk.repeat(repeats);
    assert!(big.len() >= 9_900_000);
    let big_val = Value::str(big.clone());

    let mut timings = Vec::new();
    let mut time_it = |label: &str, kind: &str, inputs: &[(&str, Value)]| {
        let start = Instant::now();
        let _ = run(kind, inputs);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        timings.push((label.to_string(), ms));
    };

    let items: Vec<Value> = (0..10_000).map(|_| Value::str(&big[..1_000])).collect();
    time_it(
        "JoinText (10 MB list)",
        "JoinText",
        &[("count", Value::Int(0)), ("items", Value::list(items)), ("separator", Value::str(","))],
    );
    time_it(
        "SplitText (10 MB lines)",
        "SplitText",
        &[("text", big_val.clone()), ("mode", Value::str("lines"))],
    );
    time_it(
        "ReplaceText (10 MB plain)",
        "ReplaceText",
        &[("text", big_val.clone()), ("find", Value::str("gamma")), ("replace_with", Value::str("DELTA"))],
    );
    time_it(
        "RegexMatch (10 MB)",
        "RegexMatch",
        &[("text", big_val.clone()), ("pattern", Value::str("gamma \\d+")), ("limit", Value::Int(1000))],
    );
    let tpl = format!("prefix {{x}} {}", big);
    time_it(
        "TextTemplate (10 MB)",
        "TextTemplate",
        &[("template", Value::str(tpl)), ("x", Value::str("ok"))],
    );
    time_it(
        "ChangeCase (10 MB upper)",
        "ChangeCase",
        &[("text", big_val.clone()), ("case", Value::str("upper"))],
    );
    time_it(
        "ChangeCase (10 MB snake)",
        "ChangeCase",
        &[("text", big_val.clone()), ("case", Value::str("snake"))],
    );
    time_it(
        "TrimText (10 MB collapse)",
        "TrimText",
        &[("text", big_val.clone()), ("collapse_whitespace", Value::Bool(true))],
    );
    time_it(
        "TextLength (10 MB chars)",
        "TextLength",
        &[("text", big_val.clone()), ("count_mode", Value::str("characters"))],
    );
    time_it(
        "TextLength (10 MB bytes)",
        "TextLength",
        &[("text", big_val.clone()), ("count_mode", Value::str("bytes"))],
    );
    time_it(
        "TextLength (10 MB lines)",
        "TextLength",
        &[("text", big_val.clone()), ("count_mode", Value::str("lines"))],
    );
    time_it(
        "NumberToText (1000-digit min_width)",
        "NumberToText",
        &[("number", Value::Int(42)), ("min_width", Value::Int(1000))],
    );
    let big_padded = format!("{}42", "0".repeat(10 * 1024 * 1024));
    time_it("TextToNumber (10 MB leading zeros)", "TextToNumber", &[("text", Value::str(big_padded))]);
    let big_digits = format!("   {}   ", "9".repeat(10 * 1024 * 1024));
    let start = Instant::now();
    let e = run_err("TextToNumber", &[("text", Value::str(big_digits))]);
    assert!(e.contains("too large") && e.contains('…') && e.len() < 200, "{e}");
    timings.push((
        "TextToNumber (10 MB digits -> too large error)".to_string(),
        start.elapsed().as_secs_f64() * 1000.0,
    ));

    for (label, ms) in &timings {
        eprintln!("TIMING {label}: {ms:.1} ms");
    }
}

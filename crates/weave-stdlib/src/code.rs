// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The code nodes (`weave.library.code.nodes.code`) and the Markdown
//! nodes (`weave.library.markdown`): viewers, editors, the editors that
//! upstream text overwrites, and the diff.

use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::basic::splitlines;
use crate::{declaration, difflib, dynamic_entry, entry, get, out, py, shape};

/// A code node's language while its `language` input is unconnected.
pub const DEFAULT_LANGUAGE: &str = "python";

/// `_LANGUAGES` of `code_syntax.languages`: name or alias -> language.
const LANGUAGES: &[(&str, &str)] = &[
    ("python", "python"),
    ("py", "python"),
    ("pyi", "python"),
    ("javascript", "javascript"),
    ("js", "javascript"),
    ("typescript", "typescript"),
    ("ts", "typescript"),
    ("tsx", "typescript"),
    ("mts", "typescript"),
    ("json", "json"),
    ("bash", "bash"),
    ("shell", "shell"),
    ("sh", "shell"),
    ("zsh", "shell"),
    ("fish", "shell"),
    ("ksh", "shell"),
    ("csh", "shell"),
    ("tcsh", "shell"),
    ("c", "c"),
    ("h", "c"),
    ("cpp", "cpp"),
    ("c++", "cpp"),
    ("hpp", "cpp"),
    ("cc", "cpp"),
    ("hh", "cpp"),
    ("cxx", "cpp"),
    ("hxx", "cpp"),
    ("csharp", "csharp"),
    ("cs", "csharp"),
    ("java", "java"),
    ("ruby", "ruby"),
    ("rb", "ruby"),
    ("erb", "ruby"),
    ("gemspec", "ruby"),
    ("elixir", "elixir"),
    ("ex", "elixir"),
    ("exs", "elixir"),
    ("rust", "rust"),
    ("rs", "rust"),
];

/// `detect_language_from_filename`'s `_EXT_MAP`, in its order.
const EXTENSIONS: &[(&str, &str)] = &[
    (".py", "python"),
    (".pyw", "python"),
    (".pyi", "python"),
    (".js", "javascript"),
    (".jsx", "javascript"),
    (".mjs", "javascript"),
    (".ts", "typescript"),
    (".tsx", "typescript"),
    (".mts", "typescript"),
    (".json", "json"),
    (".sh", "shell"),
    (".bash", "bash"),
    (".zsh", "shell"),
    (".fish", "shell"),
    (".ksh", "shell"),
    (".csh", "shell"),
    (".tcsh", "shell"),
    (".c", "c"),
    (".h", "c"),
    (".cpp", "cpp"),
    (".hpp", "cpp"),
    (".cc", "cpp"),
    (".hh", "cpp"),
    (".cxx", "cpp"),
    (".hxx", "cpp"),
    (".cs", "csharp"),
    (".java", "java"),
    (".rb", "ruby"),
    (".erb", "ruby"),
    (".gemspec", "ruby"),
    (".ex", "elixir"),
    (".exs", "elixir"),
    (".rs", "rust"),
];

/// `resolve_language`: a language name, alias or file name to the
/// language's name; an unknown hint is kept as it is.
pub fn resolve_language(hint: &str, default: &str) -> String {
    if hint.is_empty() {
        return default.to_string();
    }
    let lower = hint.to_lowercase();
    if hint.contains('.')
        && let Some((_, lang)) = EXTENSIONS.iter().find(|(ext, _)| lower.ends_with(ext))
    {
        return lang.to_string();
    }
    match LANGUAGES.iter().find(|(name, _)| *name == lower) {
        Some((_, lang)) => lang.to_string(),
        None => hint.to_string(),
    }
}

/// `str(x or "")`.
fn text_or_empty(v: &Value) -> String {
    if py::truthy(v) { py::str(v) } else { String::new() }
}

fn language_of(values: &ValueMap) -> String {
    resolve_language(&text_or_empty(get(values, "language")), DEFAULT_LANGUAGE)
}

/// The one control each code class adds for its language.
pub(crate) fn code_structure(kind: &str, facts: &Json) -> Json {
    let lang = facts.get("language").cloned().unwrap_or(Json::Null);
    let display = |name: &str, format: &str| {
        json!({
            "datatype": "string", "default": "", "description": "", "format": format, "kind": "display",
            "label": null, "language": lang, "muted": true, "name": name, "persisted": false, "role": "DISPLAY",
        })
    };
    let control = match kind {
        "CodeDisplay" => display("rendered_code", "code"),
        "CodeDiff" => display("rendered_diff", "diff"),
        _ => json!({
            "datatype": "string", "debounce_ms": 100, "default": "", "description": "", "kind": "code",
            "label": null, "language": lang, "name": "internal_code", "persisted": true, "role": "INTERNAL",
        }),
    };
    json!({"controls": [control], "inputs": [], "outputs": []})
}

pub(crate) const CODE_KINDS: [&str; 4] = ["CodeDisplay", "CodeInput", "CodeEdit", "CodeDiff"];

struct LanguageHooks {
    kind: &'static str,
    /// The editors that upstream text overwrites.
    edit: Option<Arc<Overwrite>>,
}
impl Hooks for LanguageHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({"language": language_of(values)})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration(self.kind), &code_structure(self.kind, &facts.to_json().unwrap_or(Json::Null)))
    }
    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        if let Some(edit) = &self.edit {
            edit.on_finished(ui);
        }
        Ok(())
    }
    fn wants_finished(&self) -> bool {
        self.edit.is_some()
    }
}

/// The overwrite of an editor by its upstream text: the last upstream
/// text seen, and one waiting to be written into the editor (`ui.set`
/// after the run, on the main thread).
#[derive(Default)]
pub(crate) struct Overwrite {
    control: &'static str,
    state: Mutex<(Option<Value>, Option<Value>)>,
}
impl Overwrite {
    fn new(control: &'static str) -> Arc<Overwrite> {
        Arc::new(Overwrite { control, state: Mutex::default() })
    }
    /// The upstream text when it is new, else `None` (the local text goes out).
    fn incoming(&self, incoming: &Value) -> Option<Value> {
        if incoming.is_none() {
            return None;
        }
        let mut st = self.state.lock().expect("overwrite state");
        if st.0.as_ref() == Some(incoming) {
            return None;
        }
        st.0 = Some(incoming.clone());
        st.1 = Some(incoming.clone());
        Some(incoming.clone())
    }
    fn on_finished(&self, ui: &mut Ui) {
        if let Some(text) = self.state.lock().expect("overwrite state").1.take() {
            ui.set(self.control, text);
        }
    }
}

/// `CodeDisplay`: shows the code; passes it and the language on.
#[derive(Default)]
pub struct CodeDisplay;
impl Kernel for CodeDisplay {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let code = text_or_empty(get(inputs, "code"));
        ctx.display("rendered_code", Value::str(&code));
        out([("code", Value::str(code)), ("language", Value::str(language_of(inputs)))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(LanguageHooks { kind: "CodeDisplay", edit: None }))
    }
}

/// `CodeInput`: the editor's text.
#[derive(Default)]
pub struct CodeInput;
impl Kernel for CodeInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([
            ("code", Value::str(text_or_empty(get(inputs, "internal_code")))),
            ("language", Value::str(language_of(inputs))),
        ])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(LanguageHooks { kind: "CodeInput", edit: None }))
    }
}

/// `CodeEdit`: new upstream text replaces the editor's and goes
/// out; until it changes again, local edits go out.
pub struct CodeEditInput(Arc<Overwrite>);
impl Default for CodeEditInput {
    fn default() -> Self {
        CodeEditInput(Overwrite::new("internal_code"))
    }
}
impl Kernel for CodeEditInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let language = Value::str(language_of(inputs));
        let text = match self.0.incoming(get(inputs, "code_in")) {
            Some(incoming) => incoming,
            None => Value::str(text_or_empty(get(inputs, "internal_code"))),
        };
        out([("code_out", text), ("language", language)])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(LanguageHooks { kind: "CodeEdit", edit: Some(self.0.clone()) }))
    }
}

/// `make_unified_diff(old, new, fromfile="before", tofile="after", n=3)`.
pub fn make_unified_diff(old: &str, new: &str) -> String {
    difflib::unified_diff(&splitlines(old), &splitlines(new), "before", "after", 3).join("\n")
}

/// `CodeDiff`: the unified diff of `old` and `new`.
#[derive(Default)]
pub struct CodeDiff;
impl Kernel for CodeDiff {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let diff = make_unified_diff(&text_or_empty(get(inputs, "old")), &text_or_empty(get(inputs, "new")));
        ctx.display("rendered_diff", Value::str(&diff));
        out([("diff", Value::str(diff)), ("language", Value::str(language_of(inputs)))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(LanguageHooks { kind: "CodeDiff", edit: None }))
    }
}

// --- Markdown -------------------------------------------------------------

const MD_WAITING: &str = "*Waiting for Markdown data...*";

/// Raw HTML blocks rendered as escaped literal text instead of omitted.
struct EscapedHtmlBlockRenderer {
    writer: mordant::renderer::html::Writer,
}

impl<W: mordant::renderer::TextWrite> mordant::renderer::RenderNode<W> for EscapedHtmlBlockRenderer {
    fn render_node<'a>(
        &self,
        writer: &mut W,
        source: &'a str,
        arena: &'a mordant::ast::Arena,
        node_ref: mordant::ast::NodeRef,
        entering: bool,
        _context: &mut mordant::renderer::Context,
    ) -> mordant::Result<mordant::ast::WalkStatus> {
        if entering {
            let block = mordant::as_kind_data!(arena, node_ref, HtmlBlock);
            for line in block.value().iter(source) {
                self.writer.raw_write(writer, &line)?;
            }
        }
        Ok(mordant::ast::WalkStatus::Continue)
    }
}

impl<'r, W: mordant::renderer::TextWrite + 'r> mordant::renderer::NodeRenderer<'r, W>
    for EscapedHtmlBlockRenderer
{
    fn register_node_renderer_fn(self, registry: &mut impl mordant::renderer::NodeRendererRegistry<'r, W>) {
        registry.register_node_renderer_fn(
            std::any::TypeId::of::<mordant::ast::HtmlBlock>(),
            mordant::renderer::BoxRenderNode::new(self),
        );
    }
}

/// Inline raw HTML rendered as escaped literal text instead of omitted.
struct EscapedRawHtmlRenderer {
    writer: mordant::renderer::html::Writer,
}

impl<W: mordant::renderer::TextWrite> mordant::renderer::RenderNode<W> for EscapedRawHtmlRenderer {
    fn render_node<'a>(
        &self,
        writer: &mut W,
        source: &'a str,
        arena: &'a mordant::ast::Arena,
        node_ref: mordant::ast::NodeRef,
        entering: bool,
        _context: &mut mordant::renderer::Context,
    ) -> mordant::Result<mordant::ast::WalkStatus> {
        if entering {
            let raw = mordant::as_kind_data!(arena, node_ref, RawHtml);
            self.writer.raw_write(writer, &raw.str(source))?;
        }
        Ok(mordant::ast::WalkStatus::Continue)
    }
}

impl<'r, W: mordant::renderer::TextWrite + 'r> mordant::renderer::NodeRenderer<'r, W>
    for EscapedRawHtmlRenderer
{
    fn register_node_renderer_fn(self, registry: &mut impl mordant::renderer::NodeRendererRegistry<'r, W>) {
        registry.register_node_renderer_fn(
            std::any::TypeId::of::<mordant::ast::RawHtml>(),
            mordant::renderer::BoxRenderNode::new(self),
        );
    }
}

/// Guard against endless loops and panics in `yaml-peg 1.0.9`:
/// - `string_quoted` has no EOF check on malformed quoted scalars (and misparses
///   `\\"` as `\` followed by an escaped `\"`, swallowing the closing quote);
/// - `tag` indexes `p.tag[&tag]` directly for `!name!...` handles and panics
///   when the handle is undefined.
///
/// Strict per-line rule:
/// - a block containing `\0` is rejected;
/// - any line containing a `!handle!` tag is rejected;
/// - a line with no `"` and no `'` is allowed;
/// - after a plain `key:` or `- ` prefix, a single complete `"..."`
///   (allowing only `\"` escapes, rejecting `\\` and other backslashes) or
///   `'...'` (respecting `''`) running to the end of the line is allowed;
/// - otherwise, the line must contain no `"` and every `'` must sit strictly
///   between two letters (e.g. `title: It's here`).
///
/// Anything else falls back to ordinary Markdown.
fn has_unsafe_frontmatter_line(yaml: &str) -> bool {
    if yaml.contains('\0') {
        return true;
    }
    for line in yaml.split(['\n', '\r']) {
        if has_tag_handle(line) {
            return true;
        }
        if !line.contains(['"', '\'']) {
            continue;
        }
        if is_single_quoted_value_line(line) {
            continue;
        }
        if line.contains('"') {
            return true;
        }
        let chars: Vec<char> = line.chars().collect();
        for (i, &ch) in chars.iter().enumerate() {
            if ch == '\'' {
                let between_letters = i > 0
                    && i + 1 < chars.len()
                    && chars[i - 1].is_alphabetic()
                    && chars[i + 1].is_alphabetic();
                if !between_letters {
                    return true;
                }
            }
        }
    }
    false
}

/// True when `line` contains a YAML named tag handle (`!<alnum-or-hyphen>+!`),
/// which panics inside `yaml-peg 1.0.9` when not declared in `%TAG`.
fn has_tag_handle(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'!' && bytes.get(i + 1).is_some_and(u8::is_ascii_alphanumeric) {
            let mut j = i + 2;
            while bytes.get(j).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-') {
                j += 1;
            }
            if bytes.get(j) == Some(&b'!') {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

/// True when `key` is a simple unquoted YAML mapping key (no block-scalar,
/// flow, tag, anchor, quote, or whitespace characters).
fn is_plain_yaml_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_alphanumeric() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

/// True when `line` is `<plain key: | - > <"..." | '...'>` with nothing after
/// the closing quote except whitespace.
fn is_single_quoted_value_line(line: &str) -> bool {
    let trimmed = line.trim_end_matches([' ', '\t']);
    let value = if let Some((prefix, rest)) = trimmed.split_once(':') {
        if !is_plain_yaml_key(prefix.trim_matches([' ', '\t'])) {
            return false;
        }
        rest.trim_start_matches([' ', '\t'])
    } else if let Some(rest) = trimmed.trim_start_matches([' ', '\t']).strip_prefix("- ") {
        rest.trim_start_matches([' ', '\t'])
    } else {
        return false;
    };
    let chars: Vec<char> = value.chars().collect();
    let Some(&quote @ ('"' | '\'')) = chars.first() else {
        return false;
    };
    let mut i = 1;
    while i < chars.len() {
        if quote == '"' && chars[i] == '\\' {
            // `yaml-peg 1.0.9` misparses `\\"` as `\` + escaped `\"`, which
            // swallows the closing quote and loops at EOF; only allow `\"`.
            if chars.get(i + 1) != Some(&'"') {
                return false;
            }
            i += 2;
            continue;
        }
        if quote == '\'' && chars[i] == '\'' && chars.get(i + 1) == Some(&'\'') {
            i += 2;
            continue;
        }
        if chars[i] == quote {
            return i + 1 == chars.len();
        }
        i += 1;
    }
    false
}

/// Whether a Markdown document's leading `---` block may safely be passed to
/// Mordant's YAML frontmatter parser (`yaml-peg 1.0.9`). Returns `true` when
/// there is no closed frontmatter candidate, or when every line of the
/// candidate passes the strict quote check.
pub fn allow_frontmatter(source: &str) -> bool {
    match lace_markdown::scan_frontmatter(source).block {
        Some(block) => !has_unsafe_frontmatter_line(&source[block.yaml]),
        None => true,
    }
}

/// True when Mordant's `meta` transformer inserted a synthetic YAML error or
/// non-mapping comment at the top of the document (with no source position).
fn has_synthetic_meta_error(
    arena: &mordant::ast::Arena,
    doc_ref: mordant::ast::NodeRef,
    source: &str,
) -> bool {
    let Some(first) = arena[doc_ref].first_child() else { return false };
    let node = &arena[first];
    if node.pos().is_some() {
        return false;
    }
    if let mordant::ast::KindData::HtmlBlock(html) = node.kind_data() {
        let text: String = html.value().iter(source).collect();
        return text.starts_with("<!-- Error parsing YAML metadata:")
            || text.starts_with("<!-- YAML metadata must be a mapping -->");
    }
    false
}

/// Parse *md* with Mordant using GFM tables, strikethrough, task lists,
/// bare-URL linkify (`http`/`https`/`mailto` only), footnotes, and optional
/// YAML frontmatter.
fn parse_markdown(md: &str, include_meta: bool) -> (mordant::ast::Arena, mordant::ast::NodeRef) {
    use mordant::parser::{self, ParserExtension as _};

    let engines = if include_meta {
        mordant::Engines::only(&[mordant::Engine::Footnotes, mordant::Engine::Meta])
    } else {
        mordant::Engines::only(&[mordant::Engine::Footnotes])
    };
    let parser_opts = parser::Options { engines, ..Default::default() };
    let linkify_opts = parser::LinkifyOptions {
        allowed_protocols: vec!["http".to_string(), "https".to_string(), "mailto".to_string()],
        ..Default::default()
    };
    let parser = parser::Parser::with_extensions(
        parser_opts,
        parser::parser_extension(move |p: &mut parser::Parser| {
            parser::gfm_table()
                .and(parser::gfm_strikethrough())
                .and(parser::gfm_task_list_item())
                .and(parser::gfm_linkify(linkify_opts))
                .and(mordant::footnote::footnote_parser_extension())
                .apply(p);
            if include_meta {
                mordant::meta::meta_parser_extension(mordant::meta::MetaParserOptions::default()).apply(p);
            }
        }),
    );
    let mut reader = mordant::text::BasicReader::new(md);
    parser.parse(&mut reader)
}

/// Markdown as HTML via Mordant: CommonMark with GitHub's tables,
/// strikethrough, task lists and bare-URL linkify (`http`/`https`/`mailto`),
/// footnotes, and closed valid YAML frontmatter; unclosed, non-YAML and
/// invalid-YAML leading `---` blocks are kept as ordinary Markdown with no
/// parser error comment. Raw HTML in the text is escaped (V6's
/// `safe_mode=True`) and dangerous URL schemes are dropped by Mordant's
/// default `allows_unsafe = false`.
pub fn markdown_to_html(md: &str) -> Result<String, String> {
    use mordant::renderer::NoRendererOptions;
    use mordant::renderer::html::{self, RendererExtension as _};

    let try_meta = lace_markdown::has_closed_frontmatter(md) && allow_frontmatter(md);
    let (arena, doc_ref) = if try_meta {
        let parsed = parse_markdown(md, true);
        if has_synthetic_meta_error(&parsed.0, parsed.1, md) { parse_markdown(md, false) } else { parsed }
    } else {
        parse_markdown(md, false)
    };

    let engines = mordant::Engines::only(&[mordant::Engine::Footnotes]);
    let html_opts = html::Options { allows_unsafe: false, engines, ..Default::default() };
    let renderer_ext = mordant::footnote::footnote_html_renderer_extension(
        mordant::footnote::FootnoteHtmlRendererOptions::default(),
    )
    .and(html::renderer_extension(|r: &mut html::Renderer<'_, String>| {
        r.add_node_renderer(
            |opts| EscapedHtmlBlockRenderer { writer: html::Writer::with_options(opts) },
            NoRendererOptions,
        );
        r.add_node_renderer(
            |opts| EscapedRawHtmlRenderer { writer: html::Writer::with_options(opts) },
            NoRendererOptions,
        );
    }));

    let renderer = html::Renderer::with_extensions(html_opts, renderer_ext);
    let mut html = String::new();
    renderer.render(&mut html, md, &arena, doc_ref).map_err(|e| e.to_string())?;
    // Trim trailing newline added by Mordant so single-block outputs match
    // existing examples (e.g. "<h1>Hi</h1>").
    let trimmed_len = html.trim_end_matches('\n').len();
    html.truncate(trimmed_len);
    Ok(html)
}

/// `MarkdownDisplay`: shows the Markdown and puts out its HTML.
#[derive(Default)]
pub struct MarkdownDisplay;
impl Kernel for MarkdownDisplay {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let md = text_or_empty(get(inputs, "markdown"));
        if md.is_empty() {
            ctx.display("rendered_html", MD_WAITING);
            return out([("html", Value::str("<p style='color:#888;'>Waiting for Markdown data...</p>"))]);
        }
        ctx.display("rendered_html", Value::str(&md));
        let html =
            markdown_to_html(&md).unwrap_or_else(|_| "<p style='color:#d32f2f;'>Conversion Error</p>".into());
        out([("html", Value::str(html))])
    }
}

/// `MarkdownInput`: the editor's text.
#[derive(Default)]
pub struct MarkdownInput;
impl Kernel for MarkdownInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([("markdown", Value::str(text_or_empty(get(inputs, "internal_markdown"))))])
    }
}

struct OverwriteHooks(Arc<Overwrite>);
impl Hooks for OverwriteHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        self.0.on_finished(ui);
        Ok(())
    }
    fn wants_finished(&self) -> bool {
        true
    }
}

/// `MarkdownEdit`: as [`CodeEditInput`], for Markdown.
pub struct MarkdownEditInput(Arc<Overwrite>);
impl Default for MarkdownEditInput {
    fn default() -> Self {
        MarkdownEditInput(Overwrite::new("internal_markdown"))
    }
}
impl Kernel for MarkdownEditInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let text = match self.0.incoming(get(inputs, "markdown_in")) {
            Some(incoming) => incoming,
            None => Value::str(text_or_empty(get(inputs, "internal_markdown"))),
        };
        out([("markdown_out", text)])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(OverwriteHooks(self.0.clone())))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let initial = || json!({"language": DEFAULT_LANGUAGE});
    vec![
        dynamic_entry::<CodeDisplay>("CodeDisplay", initial()),
        dynamic_entry::<CodeInput>("CodeInput", initial()),
        dynamic_entry::<CodeEditInput>("CodeEdit", initial()),
        dynamic_entry::<CodeDiff>("CodeDiff", initial()),
        entry::<MarkdownDisplay>("MarkdownDisplay"),
        entry::<MarkdownInput>("MarkdownInput"),
        entry::<MarkdownEditInput>("MarkdownEdit"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_resolve_as_v6() {
        assert_eq!(resolve_language("", "python"), "python");
        assert_eq!(resolve_language("lib.rs", "python"), "rust");
        assert_eq!(resolve_language("JSON", "python"), "json");
        assert_eq!(resolve_language("x.erb", "python"), "ruby");
        assert_eq!(resolve_language("nonsense", "python"), "nonsense");
        assert_eq!(resolve_language("v1.2", "python"), "v1.2");
    }

    #[test]
    fn markdown_escapes_raw_html() {
        let html = markdown_to_html("# Hi\n\n<script>x</script>\n\n~~no~~").unwrap();
        assert!(
            html.contains("<h1>Hi</h1>") && html.contains("&lt;script&gt;") && html.contains("<del>no</del>"),
            "{html}"
        );
        assert!(!html.contains("<script>"), "{html}");
    }

    #[test]
    fn markdown_html_covers_main_constructs() {
        assert_eq!(markdown_to_html("# Hi").unwrap(), "<h1>Hi</h1>");
        assert_eq!(markdown_to_html("").unwrap(), "");

        // Headings, emphasis, inline code, links, lists, blockquote, fenced code
        let doc = "\
# Title

**bold** *em* `code` [link](https://example.com)

- one
- [x] done
- [ ] todo

> quoted

```rust
fn f() { let x = 1 < 2; }
```

| a | b |
|---|---|
| 1 | 2 |

Note[^1].

[^1]: Footnote body.

Inline <b>raw</b> and [bad](javascript:alert(1)).
";
        let html = markdown_to_html(doc).unwrap();
        assert!(html.contains("<h1>Title</h1>"), "{html}");
        assert!(html.contains("<strong>bold</strong>"), "{html}");
        assert!(html.contains("<em>em</em>"), "{html}");
        assert!(html.contains("<code>code</code>"), "{html}");
        assert!(html.contains("<a href=\"https://example.com\">link</a>"), "{html}");
        assert!(html.contains("<li>one</li>"), "{html}");
        assert!(html.contains("checked") && html.contains("type=\"checkbox\""), "{html}");
        assert!(html.contains("<blockquote>"), "{html}");
        assert!(html.contains("<pre><code class=\"language-rust\">") && html.contains("1 &lt; 2"), "{html}");
        assert!(
            html.contains("<table>") && html.contains("<th>a</th>") && html.contains("<td>1</td>"),
            "{html}"
        );
        assert!(html.contains("footnote") && html.contains("Footnote body."), "{html}");
        assert!(html.contains("&lt;b&gt;") && !html.contains("<b>raw</b>"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");

        // Frontmatter is consumed and not emitted as body HTML.
        let with_fm = "---\ntitle: Hello\n---\n\nBody";
        let fm_html = markdown_to_html(with_fm).unwrap();
        assert!(!fm_html.contains("title: Hello") && fm_html.contains("<p>Body</p>"), "{fm_html}");
    }

    #[test]
    fn markdown_html_handles_long_text() {
        let long = "# Heading\n\nSome **bold** text and `code`.\n\n".repeat(2_000);
        let html = markdown_to_html(&long).unwrap();
        assert!(html.contains("<h1>Heading</h1>"), "missing heading");
        assert_eq!(html.matches("<h1>Heading</h1>").count(), 2_000);
    }

    #[test]
    fn markdown_html_preserves_non_yaml_and_unclosed_frontmatter() {
        let cases = [
            // Unclosed frontmatter
            ("---\ntitle: x\n\nno end", &["title: x", "no end"][..]),
            // Closed, but not YAML
            ("---\nplain text\n---\n\nBody", &["plain text", "Body"][..]),
            // Closed with invalid YAML (yaml-peg fails on unmapped line after blank line)
            ("---\ntitle: x\n\nnot yaml\n---\n\nBody", &["title: x", "not yaml", "Body"][..]),
            // Closed with unclosed quote in YAML
            ("---\ntitle: \"unclosed\n---\n\nBody", &["unclosed", "Body"][..]),
            // Closed YAML that is a sequence, not a mapping
            ("---\n- item\n---\n\nBody", &["item", "Body"][..]),
            // Thematic break before text
            ("---\n\nAfter rule", &["<hr", "After rule"][..]),
            // Only `---`
            ("---", &["<hr"][..]),
            // CRLF unclosed frontmatter
            ("---\r\ntitle: x\r\n\r\nno end\r\n", &["title: x", "no end"][..]),
            // CRLF closed invalid YAML
            ("---\r\ntitle: x\r\n\r\nnot yaml\r\n---\r\n\r\nBody\r\n", &["title: x", "not yaml", "Body"][..]),
        ];
        for (input, expected) in cases {
            let html = markdown_to_html(input).unwrap();
            assert!(!html.contains("Error parsing YAML metadata"), "input={input:?} html={html:?}");
            assert!(!html.contains("YAML metadata must be a mapping"), "input={input:?} html={html:?}");
            for needle in expected {
                assert!(html.contains(needle), "missing {needle:?} for input={input:?} html={html:?}");
            }
        }
        // Valid CRLF frontmatter is still consumed without leaking into body.
        let valid_crlf = "---\r\ntitle: Hello\r\n---\r\n\r\nBody\r\n";
        let html = markdown_to_html(valid_crlf).unwrap();
        assert!(!html.contains("title: Hello") && html.contains("<p>Body</p>"), "{html:?}");
    }

    #[test]
    fn markdown_frontmatter_guard_allows_safe_quotes_and_rejects_hang_cases() {
        let allowed = [
            "---\ntitle: It's here\n---\n\nBody",
            "---\ntitle: \"a \\\"b\\\" c\"\n---\n\nBody",
            "---\ntitle: 'it''s'\n---\n\nBody",
            "---\ntitle: Hello!\n---\n\nBody",
            "---\ntitle: !!str hello\n---\n\nBody",
            "---\nitems:\n  - \"one\"\n  - 'two'\n---\n\nBody",
        ];
        for doc in allowed {
            assert!(allow_frontmatter(doc), "expected allowed: {doc:?}");
            let html = markdown_to_html(doc).unwrap();
            assert!(!html.contains("title:") && html.contains("<p>Body</p>"), "doc={doc:?} html={html:?}");
        }

        let rejected = [
            // Five hang cases from review
            "---\nt: >\"\n---\n\nBody",
            "---\n>'\n---\n\nBody",
            "---\nt: >-'\n---\n\nBody",
            "---\nt: >-'\\\n---\n\nBody",
            "---\nt: |\n  \n{\n #b: '\n---\n\nBody",
            "---\nk: v\n\n-\t\"\n  k: v\n\"\n---\n\nBody",
            // Additional yaml-peg 1.0.9 hangs and panics found while fuzzing
            "---\n>- c:\": '''\"\n- {#\n---\n\nBody",
            "---\nt: \"\\\\\"\n---\n\nBody",
            "---\npath: \"C:\\\\\"\n---\n\nBody",
            "---\nt: \"!t ) #>+a\\\\\"\n---\n\nBody",
            "---\nt: !foo!bar\n---\n\nBody",
            // Multi-line quoted value falls back to ordinary Markdown
            "---\ntitle: \"line1\nline2\"\n---\n\nBody",
        ];
        for doc in rejected {
            assert!(!allow_frontmatter(doc), "expected rejected: {doc:?}");
            let html = markdown_to_html(doc).unwrap();
            assert!(html.contains("Body"), "doc={doc:?} html={html:?}");
            assert!(!html.contains("Error parsing YAML metadata"), "doc={doc:?} html={html:?}");
        }
    }

    #[test]
    fn markdown_frontmatter_random_short_run_returns_without_panic() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let bits = [
            "\"",
            "'",
            "\"\"",
            "''",
            "'''",
            "\\",
            "\\\"",
            "\\\\",
            "\\'",
            "\"\\\\\"",
            "\"a\\\\\"",
            "\"a\\\"b\"",
            "\"a\\\\\\\"b\"",
            "\"a\\\"\"",
            "\"C:\\\\\"",
            "'it''s'",
            "'a\\'",
            ">- c:\": '''\"",
            "!foo!bar",
            "a",
            "b: ",
            "c:",
            ": ",
            "- ",
            "-",
            "#",
            " #",
            "\n",
            "\n  ",
            "\n- ",
            "[",
            "]",
            "{",
            "}",
            ",",
            " ",
            "\t",
            "|",
            "|+",
            "|-",
            "|\n  ",
            ">",
            ">+",
            ">-",
            ">\n ",
            ">\"",
            ">'",
            ">-'",
            "&a ",
            "*a",
            "!t ",
            "!!str ",
            "? ",
            "?",
            "%",
            "@",
            "`",
            "é",
            "a\"",
            "a'",
            "\"a\"\"",
            "'a'''",
            "a\"b\"",
            "\r",
            "\r\n",
            "\n\n",
            "~",
            "x: \"y\"\n",
            "key: 'v'\n",
            "k: v\n",
            "...",
            "\n...\n",
            "0x1",
            "(",
            ")",
            "=",
            "<<: ",
            "\u{0}",
        ];
        let mut seed: u64 = 0x5EED_0001_CAFE_BABE;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (tx, rx) = mpsc::channel::<String>();
        let (dtx, drx) = mpsc::channel::<bool>();
        let worker = std::thread::spawn(move || {
            for s in rx {
                let ok = std::panic::catch_unwind(|| markdown_to_html(&s)).is_ok();
                if dtx.send(ok).is_err() {
                    return;
                }
            }
        });
        let start = Instant::now();
        let mut count = 0usize;
        while start.elapsed() < Duration::from_millis(1500) && count < 5_000 {
            let mut y = String::from(if next() % 2 == 0 { "t: " } else { "" });
            for _ in 0..(1 + next() % 11) {
                y.push_str(bits[(next() % bits.len() as u64) as usize]);
            }
            let doc = format!("---\n{y}\n---\n\nBody");
            tx.send(doc.clone()).unwrap();
            match drx.recv_timeout(Duration::from_secs(1)) {
                Ok(true) => {}
                Ok(false) => panic!("markdown_to_html panicked on {doc:?}"),
                Err(_) => panic!("markdown_to_html hung on {doc:?}"),
            }
            count += 1;
        }
        drop(tx);
        worker.join().unwrap();
        assert!(count > 0);
    }

    #[test]
    fn markdown_html_linkifies_bare_urls_within_safe_schemes() {
        let html = markdown_to_html("see https://example.com/a and www.example.com and ftp://example.com/b")
            .unwrap();
        assert_eq!(html.matches("<a ").count(), 2, "{html:?}");
        assert!(html.contains("href=\"https://example.com/a\""), "{html:?}");
        assert!(
            html.contains("href=\"http://www.example.com\"")
                || html.contains("href=\"https://www.example.com\""),
            "{html:?}"
        );
        assert!(!html.contains("href=\"ftp://"), "{html:?}");
        assert!(html.contains("ftp://example.com/b"), "{html:?}");
    }
}

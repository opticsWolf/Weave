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
        "CodeDisplayNode" => display("rendered_code", "code"),
        "CodeDiffNode" => display("rendered_diff", "diff"),
        _ => json!({
            "datatype": "string", "debounce_ms": 100, "default": "", "description": "", "kind": "code",
            "label": null, "language": lang, "name": "internal_code", "persisted": true, "role": "INTERNAL",
        }),
    };
    json!({"controls": [control], "inputs": [], "outputs": []})
}

pub(crate) const CODE_KINDS: [&str; 4] =
    ["CodeDisplayNode", "CodeInputNode", "CodeEditInputNode", "CodeDiffNode"];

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

/// `CodeDisplayNode`: shows the code; passes it and the language on.
#[derive(Default)]
pub struct CodeDisplay;
impl Kernel for CodeDisplay {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let code = text_or_empty(get(inputs, "code"));
        ctx.display("rendered_code", Value::str(&code));
        out([("code", Value::str(code)), ("language", Value::str(language_of(inputs)))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(LanguageHooks { kind: "CodeDisplayNode", edit: None }))
    }
}

/// `CodeInputNode`: the editor's text.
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
        Some(Arc::new(LanguageHooks { kind: "CodeInputNode", edit: None }))
    }
}

/// `CodeEditInputNode`: new upstream text replaces the editor's and goes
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
        Some(Arc::new(LanguageHooks { kind: "CodeEditInputNode", edit: Some(self.0.clone()) }))
    }
}

/// `make_unified_diff(old, new, fromfile="before", tofile="after", n=3)`.
pub fn make_unified_diff(old: &str, new: &str) -> String {
    difflib::unified_diff(&splitlines(old), &splitlines(new), "before", "after", 3).join("\n")
}

/// `CodeDiffNode`: the unified diff of `old` and `new`.
#[derive(Default)]
pub struct CodeDiff;
impl Kernel for CodeDiff {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let diff = make_unified_diff(&text_or_empty(get(inputs, "old")), &text_or_empty(get(inputs, "new")));
        ctx.display("rendered_diff", Value::str(&diff));
        out([("diff", Value::str(diff)), ("language", Value::str(language_of(inputs)))])
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(LanguageHooks { kind: "CodeDiffNode", edit: None }))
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

/// Markdown as HTML via Mordant: CommonMark with GitHub's tables,
/// strikethrough and task lists, footnotes, and YAML frontmatter; raw HTML
/// in the text is escaped (V6's `safe_mode=True`). Dangerous URL schemes
/// are dropped by Mordant's default `allows_unsafe = false`.
pub fn markdown_to_html(md: &str) -> Result<String, String> {
    use mordant::parser::{self, ParserExtension as _};
    use mordant::renderer::NoRendererOptions;
    use mordant::renderer::html::{self, RendererExtension as _};

    let engines = mordant::Engines::only(&[mordant::Engine::Footnotes, mordant::Engine::Meta]);
    let parser_opts = parser::Options { engines, ..Default::default() };
    let html_opts = html::Options { allows_unsafe: false, engines, ..Default::default() };

    let parser_ext = parser::gfm_table()
        .and(parser::gfm_strikethrough())
        .and(parser::gfm_task_list_item())
        .and(mordant::footnote::footnote_parser_extension())
        .and(mordant::meta::meta_parser_extension(mordant::meta::MetaParserOptions::default()));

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

    let convert = mordant::new_markdown_to_html_string(parser_opts, html_opts, parser_ext, renderer_ext);
    let mut html = String::new();
    convert(&mut html, md).map_err(|e| e.to_string())?;
    // Trim trailing newline added by Mordant so single-block outputs match
    // existing examples (e.g. "<h1>Hi</h1>").
    let trimmed_len = html.trim_end_matches('\n').len();
    html.truncate(trimmed_len);
    Ok(html)
}

/// `MarkdownDisplayNode`: shows the Markdown and puts out its HTML.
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

/// `MarkdownInputNode`: the editor's text.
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

/// `MarkdownEditInputNode`: as [`CodeEditInput`], for Markdown.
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
        dynamic_entry::<CodeDisplay>("CodeDisplayNode", initial()),
        dynamic_entry::<CodeInput>("CodeInputNode", initial()),
        dynamic_entry::<CodeEditInput>("CodeEditInputNode", initial()),
        dynamic_entry::<CodeDiff>("CodeDiffNode", initial()),
        entry::<MarkdownDisplay>("MarkdownDisplayNode"),
        entry::<MarkdownInput>("MarkdownInputNode"),
        entry::<MarkdownEditInput>("MarkdownEditInputNode"),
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
}

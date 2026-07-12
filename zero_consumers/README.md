# zero_consumers

Modules that have **no importers anywhere** in the shipped `weave` tree.
They are parked here — **outside** the `weave` package — so nothing imports
or discovers them and the import smoke test does not walk them. This is a
holding area for review, not a package: there is no `__init__.py`, and the
files are not on any import path.

Most of this is likely code that was written but never wired in. Their
`import weave.default_widgets.*` / `weave.custom_widgets.*` lines point at
old paths (some of which moved during the widget-toolkit restructure) and
will need updating if/when a module is brought back into use.

| module | class(es) | note |
| --- | --- | --- |
| `file_search_engine.py` | `FileSearchEngine` | never imported; `file_keyword_search` node reimplements search inline — possibly meant to use this |
| `llm_stream_viewer.py` | `LLMCodeMarkdownViewer`, `CodeHtmlHighlighter` | never imported |
| `markdown_code_widget.py` | — | never imported |
| `example_custom_widget.py` | — | example widget, never imported |
| `proxy_widgets/` | proxy combobox / datetime / font, key-event filter | framework infra for embedding native widgets in the scene; no current consumers |

To revive a module: move it back into `weave/` (a feature's `widgets/` or
the shared `weave/widgets/` toolkit), fix its imports, and wire a consumer.

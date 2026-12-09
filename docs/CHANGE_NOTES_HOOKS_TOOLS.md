# Change Notes: Hook System + Tool Loop Fixes

**Date:** 2026-07-19
**Scope:** `weave/plugins/silk/functions/{hooks,agent_loop,graph_engine,tool_transport}.py`
**Trigger:** Review of the hook system and tool implementations (batch: `tool_box.py`, `reflection.py`, `agent_loop.py`).

Three defects fixed plus a new native tool-calling transport with a fence fallback.

---

## #1 — Reflection retry crashed on plain-text tool errors (agent_loop.py)

The retry block parsed the error body with `import json as _json` but caught
`except (json.JSONDecodeError, TypeError)` — and `json` was never imported at
module scope. When a tool returned a **non-JSON** error (anything
`parse_tool_error` flags via the `"Error:"` / `"Failed:"` prefix, including the
loop's own exception fallback), `_json.loads(body)` raised `JSONDecodeError`,
the `except` tuple dereferenced the undefined `json`, and the run generator died
with `NameError`. Structured JSON errors hid it (they parse fine), so tests
never hit it.

**Fix:** module-level `import json`; the schema-extraction logic is now the
`_correct_schema()` helper (returns `None` on non-JSON instead of crashing).
Regression: `test_plaintext_tool_error_does_not_crash_reflection`.

## #2 — Reflection dropped the tool result; retry used a fragile role (agent_loop.py)

On a retryable error the loop appended only a mid-conversation **`system`**
nudge and skipped the tool result entirely. Consequences for the GGUF
text-fence engine:

- A mid-conversation `system` message is template-fragile — local chat
  templates assume a single leading system message; llama.cpp may drop it or
  raise. The *normal* result path uses the always-safe `user`/"Tool Output"
  convention, but the retry path didn't.
- The model never saw the actual tool output; the errored call was invisible to
  events (`EventToolResult`) and to `EventRunResult.tool_results`.
- `retry_count` was incremented **per errored call**, so one fan-out round of N
  errors injected up to 2N system messages and could exhaust the whole run's
  retry budget at once — after which identical errors were handled the opposite
  way (appended + recorded, no retry).

**Fix:** every result is now fed back in the normal slot (surfaced as
`EventToolResult`, recorded, and appended via the transport) — even when it
errored. Reflection is additive: at most **one** nudge per erroring round,
delivered through the transport in a template-safe `user` role, gated by the
run-wide budget. Regressions: `test_retryable_tool_error_triggers_reflection`
(updated), `test_fanout_errors_emit_one_reflection_and_feed_all_results`.

## #3 — Middleware chain skipped handlers on re-invocation (hooks.py)

`emit_middleware` recursed over a `handlers` list it mutated with `pop(0)` and
shared across the closure. A `wrap_*` middleware that called its `handler()`
more than once (retry / error-recovery — an advertised use case) found the list
emptied on the second call and jumped straight to the innermost op, silently
skipping every middleware between them.

**Fix:** index-based recursion over a stable list, so each `handler()` call
re-runs the *remaining* chain. Regression:
`test_middleware_handler_can_reinvoke_the_chain`.

---

## Native tool-calling transport (+ fence fallback)

New `tool_transport.py` abstracts how the loop extracts calls from a turn and
feeds results back, behind a strategy selected per run by `select_transport`:

- **`FenceTransport`** (default, universal): ` ```tool_call ` fenced JSON parsed
  from the assistant text; results persisted as `tool` turns (rendered as
  `Tool Output:` user messages). Works with any chat model.
- **`NativeTransport`**: used only when the engine advertises
  `supports_native_tools()`. Calls come from the model's own chat template +
  grammar (structured `tool_calls`), and results feed back through the native
  `tool` role with `tool_call_id` pairing.

`GraphEngine` gained the capability: `supports_native_tools()` gates on a
`supports_tools` flag on the model handle (loader sets it from GGUF template
metadata; **defaults off**), `enable_native_tools()` arms `tools=`/`tool_choice`
on `create_chat_completion`, `stream_response` accumulates streamed
`tool_calls` fragments (index-keyed, arguments concatenated across chunks),
`pull_tool_calls()` returns them as `ToolCall` objects, and `build_messages`
renders assistant `tool_calls` + native `tool` role when armed (fence mapping
otherwise). The loop is unchanged in shape — it just talks to the transport.

**Why this shape:** the internal `ToolCall` dataclass was already OpenAI-shaped;
only the wire format (fences) and history rendering (user/system wrapping) were
ad-hoc, which is exactly what made #2 awkward. Native rendering removes that,
and grammar-constrained arguments (future loader work) will collapse most
reflection retries at the source.

**Caveat — needs live validation:** native defaults **off**. The streaming
accumulation and message rendering are unit-tested against a stub
`create_chat_completion` (`test_silk_native_tools.py`), but the end-to-end path
against a real tool-aware GGUF through llama.cpp has **not** been exercised here
(no model in the test env). Enabling it for a model is a deliberate opt-in via
the handle's `supports_tools` flag.

---

## Verification

- New/updated tests: `test_silk_native_tools.py` (transport selection, native
  loop end-to-end with a fake engine, GraphEngine streaming accumulation +
  native rendering, fence path unaffected), plus additions to
  `test_silk_agent_loop.py` and `test_silk_hooks.py`.
- Full suite: **164 passed**. The suite retains the documented pre-existing,
  unrelated intermittent Qt teardown segfault at the `test_widget_interaction`
  pyqtgraph site (`docs/archive/QT_TEST_SEGFAULT_FINDINGS.md`); all changes here are Qt-free
  silk-function code with no frames in the fault dumps.

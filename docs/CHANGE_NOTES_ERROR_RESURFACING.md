# Change Notes: Tool Error Resurfacing & Self-Correction

**Date:** 2026-07-18  
**Author:** AI Assistant  
**Scope:** `weave/plugins/silk/functions/` — tool error handling and reflection loop  
**Severity:** Medium — improves model self-correction on validation errors

---

## Summary

When a tool call fails due to validation errors (wrong argument names, missing required fields, type mismatches), the model now receives the **correct JSON schema** in the error response. This enables the model to self-correct on the very first retry instead of burning all 3 reflection attempts on a futile loop.

---

## Changes Made

### 1. `tool_box.py` — `_error()` accepts `args_model`

**File:** `weave/plugins/silk/functions/tool_box.py` (lines 779-810)

**Before:**
```python
@staticmethod
def _error(
    call_id: str,
    name: str,
    error: str,
    *,
    details: Optional[list] = None,
    suggestion: Optional[str] = None,
    error_type: Optional[str] = None,
) -> dict:
    payload: dict[str, Any] = {"error": error}
    if error_type is not None:
        payload["error_type"] = error_type
    if details is not None:
        payload["details"] = details
    if suggestion is not None:
        payload["suggestion"] = suggestion
    return {
        "tool_call_id": call_id,
        "name": name,
        "content": json.dumps(payload, ensure_ascii=False),
    }
```

**After:**
```python
@staticmethod
def _error(
    call_id: str,
    name: str,
    error: str,
    *,
    details: Optional[list] = None,
    suggestion: Optional[str] = None,
    error_type: Optional[str] = None,
    args_model: Optional[Type[BaseModel]] = None,  # <-- NEW
) -> dict:
    payload: dict[str, Any] = {"error": error}
    if error_type is not None:
        payload["error_type"] = error_type
    if details is not None:
        payload["details"] = details
    if suggestion is not None:
        payload["suggestion"] = suggestion
    if args_model is not None:
        # Resurface the correct call pattern as JSON schema
        payload["correct_schema"] = args_model.model_json_schema()
    return {
        "tool_call_id": call_id,
        "name": name,
        "content": json.dumps(payload, ensure_ascii=False),
    }
```

**Rationale:** The schema is only included when `args_model` is provided (validation errors). It is not included for execution errors (timeout, disk full, segfault) where the schema is irrelevant.

---

### 2. `tool_box.py` — Pass `args_model` on validation errors

**File:** `weave/plugins/silk/functions/tool_box.py` (lines 643-658)

**Before:**
```python
except ValidationError as e:
    details = [
        f"{'.'.join(str(p) for p in err['loc'])}: {err['msg']}"
        for err in e.errors()
    ]
    results.append(
        self._error(
            tc.id,
            name,
            "Validation error: arguments do not match the required schema.",
            details=details,
        )
    )
```

**After:**
```python
except ValidationError as e:
    details = [
        f"{'.'.join(str(p) for p in err['loc'])}: {err['msg']}"
        for err in e.errors()
    ]
    results.append(
        self._error(
            tc.id,
            name,
            "Validation error: arguments do not match the required schema.",
            details=details,
            args_model=meta["args_model"],  # include correct schema for self-correction
        )
    )
```

**Rationale:** The `meta` dict contains the tool's `args_model` (the Pydantic model used for validation). Passing it to `_error()` enables the schema to be included in the error payload.

---

### 3. `agent_loop.py` — Append schema as system message on retry

**File:** `weave/plugins/silk/functions/agent_loop.py` (lines 248-278)

**Before:**
```python
is_error, error_msg = parse_tool_error(body)
if (
    is_error
    and is_retryable_tool_error(body)
    and retry_count < engine.reflection_config.max_retries
):
    yield EventReflection(...)
    engine.append_message(
        "system",
        f"{engine.reflection_config.tool_error_prompt}\n\nError: {error_msg}",
    )
    retry_count += 1
    continue
```

**After:**
```python
is_error, error_msg = parse_tool_error(body)
if (
    is_error
    and is_retryable_tool_error(body)
    and retry_count < engine.reflection_config.max_retries
):
    yield EventReflection(...)
    engine.append_message(
        "system",
        f"{engine.reflection_config.tool_error_prompt}\n\nError: {error_msg}",
    )
    # If the error payload contains a correct_schema, append it
    # as a separate system message so the model can self-correct.
    import json as _json
    try:
        error_data = _json.loads(body)
        if isinstance(error_data, dict) and "correct_schema" in error_data:
            engine.append_message(
                "system",
                f"Correct schema for retry:\n{_json.dumps(error_data['correct_schema'], indent=2)}",
            )
    except (json.JSONDecodeError, TypeError):
        pass  # not JSON — no schema to append
    retry_count += 1
    continue
```

**Rationale:** The schema is appended as a **system message** (not a tool result) so the model sees it as instruction, not as a tool output. The `import json as _json` is local to avoid a top-level import that could conflict with the module-level `import json`.

---

### 4. `reflection.py` — Update `tool_error_prompt`

**File:** `weave/plugins/silk/functions/reflection.py` (lines 36-41)

**Before:**
```python
tool_error_prompt: str = (
    "The tool call arguments did not match the schema. "
    "Please fix the arguments and try again."
)
```

**After:**
```python
tool_error_prompt: str = (
    "The tool call arguments did not match the required schema. "
    "A corrected schema is provided in the system message above. "
    "Fix the arguments and try again."
)
```

**Rationale:** The model now needs to know that a corrected schema is available in the conversation. Without this prompt, the model might not look for it.

---

## What the Model Sees

**Before (current):**
```json
{
  "error": "Validation error: arguments do not match the required schema.",
  "details": ["path: field required", "recursive: field not allowed"],
  "suggestion": "Check your arguments and try again."
}
```

System message:
```
The tool call arguments did not match the schema. Please fix the arguments and try again.

Error: Validation error: arguments do not match the required schema.
Details: path: field required
recursive: field not allowed
```

**After (with resurfaced schema):**
```json
{
  "error": "Validation error: arguments do not match the required schema.",
  "details": ["path: field required", "recursive: field not allowed"],
  "suggestion": "Check your arguments and try again.",
  "correct_schema": {
    "type": "object",
    "properties": {
      "path": {"type": "string", "description": "File path to read"},
      "recursive": {"type": "boolean", "default": false}
    },
    "required": ["path"]
  }
}
```

System messages:
```
The tool call arguments did not match the required schema. A corrected schema is provided in the system message above. Fix the arguments and try again.

Error: Validation error: arguments do not match the required schema.
Details: path: field required
recursive: field not allowed

Correct schema for retry:
{
  "type": "object",
  "properties": {
    "path": {"type": "string", "description": "File path to read"},
    "recursive": {"type": "boolean", "default": false}
  },
  "required": ["path"]
}
```

The model now sees: "Oh, it's `path` not `filename`."

---

## Trade-offs

| Concern | Mitigation |
|---|---|
| **Token bloat** — schema adds to every retry | Only included on `ValidationError` (not all errors). The schema is small (usually <500 tokens). After 3 retries the model should have learned the pattern. |
| **Prompt size** — repeated schema on each retry | The schema is appended to the *system* message (via `engine.append_message("system", ...)`), not the user message. The model can reference it without re-reading. |
| **Schema leakage** — exposing internal tool details | The schema is already sent to the model in the initial prompt as part of the tool definition. Resurfacing it in an error is not new information. |

---

## What Does NOT Change

- **Execution errors** (timeout, disk full, segfault) do NOT include the schema — they are not retryable via schema correction
- **Non-retryable errors** (`role_denied`, `budget_exceeded`) do NOT include the schema — retrying is futile
- **JSON parse errors** do NOT include the schema — the arguments weren't valid JSON, so there's no schema to reference
- **Hook error handlers** — if a hook returns a custom error string, it is appended as a tool result (not an error) with no schema

---

## Verification

- All 71 silk tests pass
- Widget linter: 0 errors, 0 warnings (51 files)
- Node linter: 0 errors, 5 warnings (pre-existing), 18 info (51 files)

---

*End of Change Notes.*

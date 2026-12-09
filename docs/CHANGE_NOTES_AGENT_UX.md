# Change Notes: Agent UX — Reflection, File Permissions, Monitors, Chat Log

**Date:** 2026-07-19
**Scope:** silk reflection/parse, file sandbox + Select Files / Permission Downselect nodes, Hook Monitor, Chat Log Display.

Five fixes/features from a round of agent-usability review.

---

## Reflection: successful tools no longer read as failures

`parse_tool_error` (and `parse_output_error`) checked **key presence**
(`if "error" in data`), so a successful tool returning `{…, "error": null}` —
which `read_file`, `write_file`, `view_file`, … all do — was flagged as a
failure. That fired a spurious "arguments did not match the required schema…
fix and try again" reflection retry on output the model had already received
(the confusing loop where the tool clearly succeeded but the model was told to
retry). Now both parsers test `data.get("error")` truthiness (`null`/`""` =
success). Tests: `test_parse_tool_error_ignores_null_or_empty_error_field`,
`test_successful_tool_with_null_error_field_triggers_no_reflection`.

## File permissions: directory-rule inheritance with per-path overrides

**Problem.** The Select Files node enumerated every existing child on check, so
files created later (by the agent, or dropped in via Explorer) weren't in the
allowlist and showed as blocked; and blocking/downgrading a single file *within*
a granted folder didn't actually take effect (the folder prefix re-granted it).

**Fix — a hierarchical policy that keeps full granularity:**
- `FileToolSandbox` gains an optional `path_modes` map (resolved-path → `read` /
  `read_write` / `blocked`) with **longest-prefix resolution**: a directory rule
  covers its subtree, and a more-specific per-path rule (including an explicit
  `blocked`) wins over an ancestor. `is_allowed` / `is_writable` /
  `assert_writable` / `_assert_safe` consult it. When unset, behavior is
  unchanged (the ToolBox-roots path).
- `sandbox_from_permissions` builds `path_modes` from the permission entries
  (blocked overrides included), under the same hard ceiling as before.
- The Select Files tree (`file_tree.py`) now stores **folder rules + explicit
  per-path overrides** instead of enumerating children. `data()` renders each
  row's *effective* mode via longest-prefix resolution, so descendants —
  including files created after selection — show (and get) the inherited mode;
  cycling a child writes an explicit override, cleaned up when it just repeats
  what's inherited. "Set All" writes one root rule (no filesystem walk).
- Both compute paths keep explicit `blocked` entries in their output (Select
  Files and Permission Downselect) so an override survives to the sandbox.
- The Select Files tree now shows the **root folder itself as the top-level
  checkable item** (previously the view was anchored *at* the root, so only its
  children showed and you couldn't grant the folder directly). The view anchors
  on the roots' common parent and hides everything not on a root's path via
  `setRowHidden` (re-applied on `directoryLoaded`, since QFileSystemModel loads
  async); each root's children are fetched proactively so it's immediately
  expandable for per-file overrides. Granting a root writes a single folder rule.
- **Multiple roots now show as multiple top-level parent items** and the
  root-switcher **combo is removed** — the view anchors on the roots' common
  ancestor and each root appears as its own parent row.
- **Set Permissions (downselect) is a full browsable tree again.** When Select
  Files switched to compact directory rules, the old downselect (which mirrored
  incoming entries as rows) showed only those few rows. It now reuses the same
  `PermissionFileTreeWidget`, driven by a **per-path ceiling** (the upstream
  grant): every path defaults to its granted mode (keep) and can be downgraded
  or blocked per file/folder, but never upgraded past the ceiling. The node
  outputs the ceiling overlaid with the user's decisions. Full per-file
  granularity is back, now on a live filesystem tree that also covers files
  added later. (`PermissionDownselectTreeWidget` is superseded; its
  `clamp_mode`/`cycle_mode` helpers remain.)
- **Fixed an eval loop in the Permission node:** the node re-applies the
  ceiling to its tree on every `on_evaluate_finished`, and the model emitted a
  value-changed (`modes_changed`) signal for it, which re-dirtied the node →
  endless `compute_finished` / `eval_fence_idle`. Ceiling changes now emit a
  separate `display_changed` signal (repaint only, no value notify), and
  `set_ceiling` early-returns when unchanged. Regression covered in
  `test_file_tree_widget.py`.

**Result:** grant a folder → everything under it (now and future) inherits that
access; new files the agent creates are automatically read+write; block or
downgrade any specific path as an override. Verified end-to-end (agent creates a
new file under a folder grant, reads it back; nested inheritance; read-only
override enforced). Resolution is unit-tested as pure functions
(`test_file_permissions_resolution.py`) plus sandbox tests
(`test_new_files_inherit_folder_grant_and_overrides_win`,
`test_upgrade_override_within_read_only_folder`).

*Granularity note:* this is strictly more granular than before — every path can
carry any mode, and the previously-broken "block/downgrade a file inside a
granted folder" case now works.

## Hook Monitor: consume the event stream

`tool_events` is emitted via `emit_stream` (preview pulses that bypass the
dataflow cache and never trigger `compute()`), but the Monitor read
`inputs.get("event")` in `compute` — so it stayed empty while a generic display
(which overrides the stream hook) showed the events. The Monitor now overrides
`on_upstream_stream("event", …)` to record + render each event, and pushes the
updated `counts` downstream as a stream preview. `compute` keeps a fallback for
a non-streaming dict source. (Shared `_record_event` dedups via `event_key`.)

## Chat Log: tools as first-class turns

The Agent's `chat_turn` was a single `{user, ai}` pair; tool activity lived only
in `tool_events`. The Agent now collects an ordered `turns` list (tool_call /
tool_result, with args, result, error) during the run and includes it in
`chat_turn`. The Chat Log renderer (`_format_turn`) interleaves them between the
user prompt and the AI answer — 🔧 tool call with args, 🔧 tool result (✓ / ⚠️),
result envelopes unwrapped to show file text, long bodies truncated. Backward
compatible: a turn without `turns` renders the old user/AI pair. Tests:
`test_silk_chat_display.py`.

---

## Verification

- Full suite: **177 passed** (was 164; +13 new tests). The suite retains the
  documented pre-existing intermittent Qt teardown segfault at the
  `test_widget_interaction` pyqtgraph site (`docs/archive/QT_TEST_SEGFAULT_FINDINGS.md`) —
  none of these changes touch that path.
- Touched node/widget files lint clean (only pre-existing `silk_role`
  lazy-registration info remains).

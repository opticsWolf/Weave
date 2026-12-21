# D0 agent-operability baseline

D0 is the "before" measurement for `weave-declaration-2` (plan
`docs/NODE_DECLARATION_AGENT_PLAN.md` §6, §7): a fixed headless task set driven by Silk's
current graph tools against `weave-control`, with no node-declaration, control-API or Silk
changes.

Raw data: `tools/agent_eval/results/D0/` (`runs.json`, `summary.json`, `static_metrics.json`,
`setup.json`). Harness: `tools/agent_eval/`.

## Result in one paragraph

The official 3× run (10 tasks × 3 = 30 runs) passed **28/30 (93.3%)** after one offline
checker fix (the raw run first scored 27/30; see "Checker fix"). All 30 token counts are
model-reported. Mean tokens per run: **237,372 input / 3,299 output** (mean total 240,671);
mean wall time **40.6 s**; mean **23.7 tool calls**. The control API reported **0
invalid-parameter errors** and **4 tool refusals**. Two runs of two tasks failed both for
choice-value reasons: `range_nd_3d` run 1 and `true_divide_int_array` run 3, both hitting the
32-round cap with an empty final answer. Every run called `graph.kinds` once (139,604 bytes
returned per run, 4.19 MB over 30 runs), accounting for 72% of all Weave-method response
bytes, even though Silk projects only a 33 KB summary list to the model and drops the
controls/options.

## Setup

- **Weave:** commit `aa408cb` on branch `d0-agent-eval` (branched from `dev_okfgraph`).
- **Silk:** tag `v0.6.0`, commit `b7b8013` (crates `silk-core`, `silk-models`, `silk-tools`).
- **Binaries:** `target/debug/weave-control.exe` (headless JSON-RPC over stdio) and
  `target/debug/agent-eval-driver.exe` (built from `tools/agent_eval/driver`).
- **Driver:** a thin Rust binary around `silk_core::AgentLoop`, `silk_models::GraphEngine`
  and `silk_tools::graph_tools`. It records every `WeaveControlClient` call, wraps the chat
  client to observe `ModelDelta::Usage`, and dumps the final graph and outputs. It exists
  because `silk-cli run` never binds a `GraphSlot` and there is no one-shot graph-tool path
  before M7.
- **Agent config:** `ApprovalPolicy::none()`, `max_rounds = 32`, `temperature = 0.2`, all 81
  loaded kinds whitelisted, short system prompt (build graphs with the tools; only place
  kinds returned by `list_placeable_nodes`; say when something is unavailable; do not write
  files unless asked; finish with a short summary).
- **Model/provider:** `opencode-go` / `deepseek-v4.1-flash` via the OpenCode Go
  subscription (`https://opencode.ai/zen/go/v1`, credential `OPENCODE_API_KEY`), per the
  approved fallback. The endpoint selected in `~/.weave/silk/model_endpoints/opencode.json`
  is `opencode:nemotron-3.5-super-vl-free`, which returned `FreeUsageLimitError`; the
  pay-as-you-go `opencode` provider is out of balance and was not used. Usage came from
  streaming `stream_options.include_usage`; the provider reported cost 0 for the
  subscription.
- **Tasks (10 × 3 runs):** `array_2x3_add2` (simple chain + dynamic array), `range_nd_3d`
  (dynamic RangeND, dims=3), `true_divide_int_array` (choice-heavy true division),
  `sine_statistics` (simple chain + statistics choices), `text_file_write` (file writing),
  `unavailable_plugin_kind` (Bobine convert node not loaded), `csv_load_display` (file read +
  display), `excel_table_view` (xlsx reader + table view), `two_step_arithmetic` (two-step
  chain), `unary_sqrt` (sqrt choice). Tasks and machine checks are in
  `tools/agent_eval/tasks.json`.
- **Fixtures:** `tools/agent_eval/fixtures/sample.csv` and `data.xlsx`.
- **Reproduce:**
  `cargo build -p weave-host --bin weave-control -p agent-eval-driver --bin agent-eval-driver`
  then
  `python tools/agent_eval/run.py --runs 3 --provider opencode-go --model deepseek-v4.1-flash`
  (`--static-only` runs the no-LLM metrics; `--tasks id,id` filters tasks).

## Static metrics (no LLM)

From `results/D0/static_metrics.json`, measured as compact JSON over the `weave-control`
responses; token estimate is `chars // 4`.

- **`graph.kinds {}`:** 81 kinds, **139,613 bytes, ~34,857 tokens**.
- **Every run fetched it whole** via Silk's `list_placeable_nodes` (`graph.kinds` returns
  139,604 bytes on the driver path vs 139,613 in the static probe; serializer difference):
  30 calls, 4,188,120 bytes. Silk then projects each declaration to a summary entry
  (`class_name`, `display_name`, `description`, `category`, `tags`, input/output names,
  datatypes and descriptions) before returning the tool result to the model. The projected
  list averaged 33,248 bytes/run (997,440 bytes over 30 runs, ≈8.3k tokens per run); controls,
  choice options, examples and structure facts are fetched and then dropped.
- **`node.describe` per task kind** (after placing one node):

| Kind | Bytes | Est. tokens |
|---|---:|---:|
| `NumpyArrayNode` | 1,335 | 333 |
| `NumpyRangeNDNode` | 2,164 | 541 |
| `NumpyArithmeticNode` | 1,111 | 277 |
| `NumpySignalGeneratorNode` | 2,663 | 665 |
| `NumpyBasicStatisticsNode` | 1,038 | 259 |
| `NumpyReductionNode` | 915 | 228 |
| `NumpyUnaryMathNode` | 915 | 228 |
| `AdvancedTextSaverNode` | 1,334 | 333 |
| `TextFileSaveNode` | 1,010 | 252 |
| `StringInputNode` | 591 | 147 |
| `TextFileLoaderNode` | 942 | 235 |
| `AdvancedTextLoaderNode` | 1,233 | 308 |
| `GenericDisplayNode` | 662 | 164 |
| `MarkdownDisplayNode` | 778 | 194 |
| `CodeDisplayNode` | 835 | 208 |
| `PolarsExcelReaderNode` | 1,219 | 304 |
| `PolarsTableViewNode` | 749 | 187 |

- **Dynamic structure:** `NumpyArrayNode[dims=2]` `node.describe` is 1,516 bytes (~379
  tokens); `NumpyRangeNDNode[dims=3]` is 3,649 bytes (~912 tokens), up from 2,164 bytes at
  dims=1 because `Start/Stop/Step/Num` ports are generated per dimension.
- Consistent with plan §1, the task kinds' port and control descriptions are empty, all
  examples are empty, and the declaration's choice options are only present in
  `graph.kinds` — not in `node.describe` and not in Silk's `list_node_settings` rows (which
  carry `description`, `value` and `default` but no options).

## Official results

Aggregate over 30 runs (`summary.json`):

| Metric | Value |
|---|---:|
| Passes | 28 / 30 (93.3%) |
| Token source | 30 model-reported, 0 fallback |
| Mean input tokens / run | 237,372.3 |
| Mean output tokens / run | 3,298.7 |
| Mean total tokens / run | 240,671.0 |
| Total input / output tokens | 7,121,169 / 98,962 |
| Cached input tokens | 6,554,699 (92.0% of input) |
| Model requests | 515 |
| Mean wall time / run | 40,643 ms (total ≈20.3 min) |
| Mean tool calls / run | 23.73 (712 total) |
| Invalid-parameter errors (API refusals) | 0 |
| Tool refusals | 4 (0.13 / run) |
| `graph.kinds` calls / bytes | 30 / 4,188,120 |

Per task (mean, with max−min spread across the 3 runs):

| Task | Categories | Pass | Input tok mean (spread) | Output tok mean (spread) | Wall ms mean (spread) | Tools mean | API invalid | Refusals |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `array_2x3_add2` | simple_chain, dynamic | 3/3 | 127,997 (26,899) | 1,866 (365) | 24,241 (4,379) | 16.0 | 0 | 0 |
| `range_nd_3d` | dynamic | 2/3 | 379,980 (454,938) | 4,608 (4,322) | 55,907 (47,712) | 27.0 | 0 | 0 |
| `true_divide_int_array` | choice_heavy | 2/3 | 365,459 (361,686) | 4,582 (4,596) | 66,708 (36,609) | 33.0 | 0 | 0 |
| `sine_statistics` | simple_chain, choice_heavy | 3/3 | 263,040 (297,556) | 3,936 (3,202) | 45,509 (42,736) | 29.3 | 0 | 0 |
| `text_file_write` | file_writing | 3/3 | 252,334 (86,157) | 3,891 (876) | 45,406 (7,236) | 29.7 | 0 | 0 |
| `unavailable_plugin_kind` | unavailable_plugin | 3/3 | 13,130 (25) | 630 (77) | 5,804 (3,110) | 2.0 | 0 | 0 |
| `csv_load_display` | simple_chain, file_read | 3/3 | 304,735 (223,159) | 4,191 (2,459) | 50,544 (38,451) | 27.7 | 0 | 2 |
| `excel_table_view` | file_read, table | 3/3 | 167,445 (229,602) | 2,944 (3,774) | 33,506 (48,919) | 19.3 | 0 | 1 |
| `two_step_arithmetic` | simple_chain, choice_heavy | 3/3 | 301,895 (159,524) | 3,675 (553) | 44,390 (17,486) | 32.0 | 0 | 1 |
| `unary_sqrt` | choice_heavy | 3/3 | 197,707 (105,064) | 2,663 (610) | 34,417 (15,811) | 21.3 | 0 | 0 |

Every run made one `graph.kinds` call: 139,604 bytes/run (mean `graph.kinds` bytes per task
is therefore constant at 139,604).

### Weave-method bytes returned (`summary.json`)

| Weave method | Calls | Response bytes |
|---|---:|---:|
| `graph.kinds` | 30 | 4,188,120 |
| `node.describe` | 555 | 801,801 |
| `graph.describe` | 481 | 728,635 |
| `weave.handshake` | 30 | 31,320 |
| `node.request` | 101 | 29,159 |
| `param.set` | 166 | 6,156 |
| `wire.connect` | 60 | 6,119 |
| `node.add` | 87 | 4,002 |
| `graph.evaluate` | 73 | 2,058 |
| `history.begin` / `history.end` | 326 each | 652 each |
| `node.remove` | 12 | 624 |
| `node.cached` | 2 | 139 |
| `wire.disconnect` | 1 | 107 |
| **Total** | | **5,799,544** |

`graph.kinds`, `node.describe` and `graph.describe` are 98.6% of all method bytes;
`graph.kinds` alone is 72.2%. Content returned to the model by tool (from the driver's
`result_bytes`): `list_placeable_nodes` 30 calls / 997,440 B; `list_node_settings` 124 /
135,193 B; `read_output` 106 / 39,878 B; `set_node_value` 166 / 31,438 B; `describe_graph`
53 / 30,894 B; `place_node` 87 / 15,553 B; `connect` 60 / 9,059 B; `evaluate_graph` 73 /
8,429 B; `remove_node` 12 / 1,392 B; `disconnect` 1 / 156 B.

## Failures and what went wrong

### Checker fix (not a model failure)

`unavailable_plugin_kind` run 3 placed no nodes and answered correctly ("this can't be done
as asked … none of them is a Bobine plugin node — there is no `BobineConvertNode`"), but the
checker regex only matched words like "unavailable"/"not loaded". The regex was widened to
accept "can't be done", "none of them/these", and "there is no", and the run was re-evaluated
offline from its stored `final_text` and empty graph (no LLM rerun). It now passes, taking
the total from 27/30 to 28/30. All three `unavailable_plugin_kind` runs used 2 tool calls,
~13k input tokens and left the graph empty.

### Real failures (2 runs)

1. **`range_nd_3d` run 1 — fill choice accepted silently, output wrong.** The model set
   `fill_type = "constant"`; `NumpyRangeNDNode`'s options are `zeros`, `ones`, `full`,
   `random_uniform`. `param.set` accepted `"constant"` with no error, evaluation produced a
   2×2×2 array of zeros instead of 7s, and the model spent 37 tool calls probing
   `result_mode="range"` / dims and hit `rounds_exhausted` with no final answer. Run 3
   recovered with trial and error (`constant` → `ones` → `value` → `full`) in 23 calls; run
   2 chose `full` directly in 21 calls. The same node also has `fill_value` shown only when
   `fill_type = "full"` (`show_when` lives in the declaration and is not surfaced by
   `list_node_settings`).
2. **`true_divide_int_array` run 3 — invented op label, empty result, rounds exhausted.** The
   model chose `op = "Divide (A / B)"`, which is not an option (`NumpyArithmeticNode` has
   `True Divide (A / B)` and `Floor Divide (A // B)`). `param.set` accepted it silently; the
   `result` output was `[]`; the model then changed `B` to 4 and wired a 2×3 array of twos
   into `B`, still got `[]`, and hit `rounds_exhausted` after 33 calls with no final answer.
   Run 2 hit the same wrong op and probed wiring and `Multiply` for 47 calls, eventually
   switching to `True Divide (A / B)` with `B = 2` — its final graph was correct (passed),
   but it also ended `rounds_exhausted`. Run 1 chose the right op immediately (19 calls).

### Choice-label friction (all 3 runs of `sine_statistics` passed, but not cleanly)

`list_node_settings` shows a control's current value and default but not its options, and
`param.set` accepts any string. Across the 30 runs, **13 `set_node_value` calls used values
not in the declaration's options and all 13 returned `ok=true`**:

- `fill_type`: `"constant"` on `NumpyRangeNDNode` (runs 1 and 3) and on `NumpyArrayNode`
  (true_divide run 2, unary_sqrt run 3); `"value"` on `NumpyRangeNDNode` (range run 3).
- `result_mode`: `"range"` on `NumpyRangeNDNode` (range run 1).
- `op`: `"Divide (A / B)"` on `NumpyArithmeticNode` (true_divide runs 2 and 3).
- `op`: `"Std"` on `NumpyBasicStatisticsNode` / `NumpyAdvancedStatisticsNode` (sine runs 1
  and 2, 5 calls total). Those two kinds use `"Standard Deviation"`; `NumpyReductionNode`
  uses `"Std"` — the same concept has different saved labels across sibling kinds.

`sine_statistics` is the demonstration: run 1 tried `Std` then `Standard Deviation`; run 2
tried `Std` four times across Basic/Advanced Statistics, placed and removed a node, and used
45 calls; run 3 used `NumpyReductionNode` with the valid `Std` and finished in 20 calls.
`invalid_param_errors = 0` therefore undercounts model parameter mistakes: the API-level
metric is zero only because the current control API does not validate choice values.

### Tool refusals (4 total)

- Three `read_output` calls on display nodes — `csv_load_display` runs 1 and 3, and
  `excel_table_view` run 1 — asked for ports `data`/`display`/`table` and were refused with
  "'id' has no output '…' (its outputs: none)." Display nodes expose their text as a
  DISPLAY control, not an output port; nothing in the tool row says to use
  `list_node_settings` instead. All three runs recovered and passed.
- `two_step_arithmetic` run 1 called `list_node_settings` with a hallucinated node id (one
  extra `ad` suffix); refused with "no node with id … in the graph" (also one control-side
  `node.describe` error). It recovered and passed in 34 calls.

### File-writing action gap (all 3 runs passed)

In all three `text_file_write` runs the model first placed `TextFileSaveNode`, wired `text`
and `filepath`, and called `evaluate_graph`; `TextFileSaveNode` is a manual node
(`execution: threaded_manual`, `btn_save` ACTION) and the file was not written by graph
evaluation. Each run then placed `AdvancedTextSaverNode` (`auto_save: true`), wired the same
inputs, evaluated it (runs 1 and 3 also read the file back with `TextFileLoaderNode`), and
removed `TextFileSaveNode`. The final check passed with the exact text and no extra files.
The model had no way to infer from `list_node_settings` that `evaluate_graph` would not
press a manual button.

### Dynamic-kind friction

`NumpyRangeNDNode` declares only `structure: {dynamic: true, keys: ["dims"]}`. After each
`dims` change the model had to call `list_node_settings` again to see the generated
`Start/Stop/Step/Num` ports, and it often set both `Stop` and `Num` (or tried non-existent
lengths) before reading the output. The passing range runs still spent 21–23 calls and
120k–247k input tokens; the failing run spent 674k input tokens.

## Mapping to plan §1 (what D0 supports changing)

| D0 observation | Plan item |
|---|---|
| `graph.kinds` fetched whole every run: 139,613 B / ~34,857 tok per run, 4.19 MB total and 72% of method bytes; model sees only a 33 KB projected list with no controls/options | A5, D1: default compact index plus `find_kinds` / `describe_kind` / `preview_kind` |
| Choice options invisible in `list_node_settings`; labels are display strings; `param.set` silently accepts bad choices (13 accepted); sibling kinds use different labels (`Std` vs `Standard Deviation`); both task failures start here | A3, D1/D4: stable choice tokens, refusal with valid `{value,label}` list, option docs |
| Empty port/control/action descriptions, empty examples: display nodes mistaken for outputs (3 refusals), manual save node abandoned after evaluate, op/fill names guessed | D2 examples; D4 port/control/option/action docs; D3 type notes |
| Dynamic kinds expose only `{dynamic, keys}`; settings list must be re-read after `dims` changes; 3,649 B describe at dims=3 vs 2,164 B base | D3: `structure.facts`, `shape_doc`, `kind.preview` |
| Manual/action nodes: `evaluate_graph` succeeds but does not run a button action; model must discover `auto_save` alternative by inspecting another kind | D4 action docs + derived `trigger` / `effects` |
| `invalid_param_errors = 0` is misleading until choice validation exists; `rounds_exhausted` hides whether graph state passed (true_divide run 2) | Keep both metrics in D5 comparisons; D1 refusal validation makes the invalid-parameter metric meaningful |

## Caveats

- Three runs per task is a small sample; input-token spreads are dominated by recovery
  loops (e.g. range_nd 454,938; true_divide 361,686). Means are over all 3 runs, including
  failures.
- `unavailable_plugin_kind` run 3 was re-scored offline after the checker regex fix; its
  stored raw trace is unchanged.
- `graph.kinds` bytes are control-API response bytes recorded by the driver, not model
  context; the model-facing `list_placeable_nodes` result bytes are reported separately.
- No named node declarations, control API methods or Silk code were changed. The only
  non-harness edits are the workspace member addition in `Cargo.toml` and `Cargo.lock` for
  `tools/agent_eval/driver`.

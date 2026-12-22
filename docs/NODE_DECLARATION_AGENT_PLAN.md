# Node declarations for agents: `weave-declaration-2`

Status (Weave 0.3.0, 2026-12-22): `weave-declaration 2.0` stable, `weave-node 2.0` stable, `weave-plugin 1.3` stable (`[[port_type]]` plugin-declared port types, built-in `dirpath_list`), `weave-control 1.1` draft (`kind.describe`, `kind.preview`, `types.describe`, behind `WEAVE_CONTRACT_DRAFTS`). All 75 bundled declarations ship on `weave-declaration-2` with examples, docs and effects, and the docs baseline has zero remaining entries. Goal: an agent (Silk first) can tell what a node is *for* and how to use it correctly, not only how to drive it.

Principle: this is an early preview with no saved graphs to keep, so there is **one path and no shims**. There is one source per declaration, one representation per value, and derived fields are computed when read, never stored. Old readers fail loudly on the new format.

## 1. Where we start

Measured at the start over the 75 bundled `weave-declaration-1` records (`crates/weave-numpy`, `crates/weave-stdlib`, `plugins/weave-polars`); in Weave 0.3.0 all 75 are `weave-declaration-2` with complete docs and examples:

| Field | State |
|---|---|
| `examples` | empty on all 75 |
| port `description` | empty on all 212 ports |
| control `description` | empty on 200 of 212 controls; empty on all 7 actions |
| `meta.description` | under 80 characters on 64 of 75 |
| `capabilities` | empty on all 75 (including file readers and writers) |
| dynamic kinds | 23, declaring only `structure: {dynamic, keys}` |
| choice options | 282 of 384 use the display label as the saved value (`"Add (A + B)"`) |
| `graph.kinds` | 130 KB for 75 kinds (about 35k tokens), fetched whole by Silk (`silk-tools/src/graph.rs`) |

Existing material to build on:
- **`declarations/samples.json`**: 1,683 recorded input → output cases, held true by `tests/parity.rs`.
- **`declarations/structures.json`**: facts → structure snapshots for every dynamic kind.
- **The engine's pure `structure(kind, facts)`.**

Where the format is wired in (all must move together):
- `weave_core::declaration` (reader, state signature);
- the `weave-declaration` schema in `weave-contracts`;
- the **weave-node contract** (1.0–1.4 name `weave-declaration-1`; `2.0` names `weave-declaration-2` in `node.wit`, `types.wit`, `process.md`, `weave_node.h`);
- the Python, TS, C and Rust SDKs, with `weave-node-macros`;
- `weave-dev` codegen and templates;
- `weave-lint`;
- Silk's `silk-nodes` (`declaration.rs`, `contract.rs`, `kernel.rs`, kinds);
- the weave-plugins skeletons. (`crates/weave-silk/src/kinds.rs` was removed in Weave 0.3.0; Silk is a plugin set on `weave-node 2.0`.)

## 2. Decisions

| # | Decision |
|---|---|
| A1 | Format `weave-declaration-2`: a clean break. Readers refuse `-1` with an error naming the format. |
| A2 | Source of truth: the bundled `declarations/*.json`, edited directly. `export_declarations.py` (V6) is retired; `samples.json` and `structures.json` stay as test oracles. |
| A3 | Choice `value` is the stable token (`"true_divide"`) and `label` is display only. No `key` field and no label matching. An invalid value is refused with the list of `{value, label}`. |
| A4 | Derived fields are computed when read, not stored: `trigger` (from `execution`), `availability` (from the plugin host), and datatype notes for a kind's ports. |
| A5 | `graph.kinds` defaults to the compact index. `detail: "full"` is for the GUI palette and excludes `examples`. |
| A6 | `kind.describe`, `kind.preview` and `types.describe` go into the existing `weave-control 1.1` draft. |
| A7 | The weave-node contract moves to **2.0** with `weave-declaration-2`. M5 just shipped 1.4. The plugins being written now (embroider, bobine, Craie) and Silk's plugin (M7) should target 2.0, so D1 lands before they declare node kinds in earnest. |

## 3. Schema `weave-declaration-2`

```jsonc
{
  "format": "weave-declaration-2",
  "kind": "NumpyArithmeticNode",
  "module": "weave.numpy.arithmetic", "language": "rust", "provider": "native",
  "meta": {
    "name": "Arithmetic", "class": "NumPy", "subclass": "Math",
    "summary": "Element-wise binary arithmetic on two arrays or scalars.",
    "description": "Applies the chosen operation element-wise with NumPy broadcasting. Use true_divide for floating-point division even on integer inputs.",
    "tags": ["math", "broadcast"],
    "aliases": ["add", "plus", "subtract", "minus", "multiply", "times", "divide"],
    "version": 1, "supersedes": []
  },
  "execution": "threaded",
  "resident": false,
  "effects": {"reads": [], "writes": [], "destructive": false, "net": false, "gpu": false,
              "deterministic": true, "cost": "cheap"},
  "capabilities": [],
  "ports": {
    "inputs": [
      {"name": "A", "type": "ndarray", "required": true, "fallback": null,
       "shape_hint": "broadcastable with B", "description": "Left operand."},
      {"name": "B", "type": "ndarray", "required": false, "fallback": "control:B",
       "shape_hint": "broadcastable with A", "description": "Right operand; the B control when unconnected."}
    ],
    "outputs": [
      {"name": "result", "type": "ndarray", "streams": false, "description": "Broadcast result."}
    ]
  },
  "controls": [
    {"kind": "choice", "name": "op", "label": "Op", "datatype": "string", "default": "add",
     "description": "Operation to apply.",
     "options": [
       {"value": "add", "label": "Add (A + B)", "doc": "Element-wise sum."},
       {"value": "true_divide", "label": "True Divide (A / B)", "doc": "Float division; float64 for integer inputs."}
     ]},
    {"kind": "separator"},
    {"kind": "action", "name": "recompute", "label": "Recompute", "effect": "recompute",
     "description": "Runs the node again with the current inputs."}
  ],
  "structure": {"dynamic": false, "keys": [], "facts": [], "shape_doc": null},
  "examples": [
    {"title": "Add a scalar to a 2x2 array", "facts": {},
     "inputs": {"A": {"__array__": {"data": [1, 2, 3, 4], "dtype": "int64", "shape": [2, 2]}}},
     "params": {"op": "add", "B": 2},
     "outputs": {"result": {"__array__": {"data": [3, 4, 5, 6], "dtype": "int64", "shape": [2, 2]}}},
     "tolerance": 1e-9}
  ],
  "native_kernel": "numpy.arithmetic",
  "state": {"api": 1, "signature": "sha256:…"}
}
```

Dynamic kinds fill `structure`:
```jsonc
"structure": {"dynamic": true, "keys": ["dims"],
  "facts": [{"name": "dims", "type": "int", "from": "control:dims", "minimum": 1, "maximum": 8,
             "default": 1, "doc": "Number of dimensions."}],
  "shape_doc": "One int input and one int control dim_<d> per dimension."}
```

Choices made in this schema, against the proposal it came from:
- **Actions stay in `controls`** (`kind: "action"`, plus `effect` and `description`), because the form is one ordered list. A separate `actions` array would lose where a button sits among the controls. `kind.describe` may also list them separately as a derived view.
- **Controls keep `kind` (the widget kind) and `datatype`.** Ports use `type`. A control `type: "choice"` next to port `type: "ndarray"` would give one word two meanings.
- **Kind names stay as they are** (`NumpyArithmeticNode`, not `numpy.math`). Renaming the 75 kinds is a separate decision (open question 1). `meta.aliases` gives search the short names without renaming.
- **`execution` keeps its current members.** There is no `auto`.
- **The stored file holds no defaults that equal the schema default.** The reader fills them in, and the wire leaves them out.
- **Not part of the state signature:** `effects`, `examples`, descriptions, `aliases`, `facts` docs. Choice values are, because the saved value changes (no saved graphs exist, so the signature change is free; bump `state.api` everywhere once).

## 4. Control API (`weave-control 1.1`)

| Method | Params | Returns |
|---|---|---|
| `graph.kinds` | `query?, class?, only?, limit?, offset?, detail?: "index"\|"full"` | index rows: `kind, name, class, subclass, summary, ports ("name:type"), execution, dynamic, availability`; plus `total`. `query` matches name, summary, tags, aliases and port types. |
| `kind.describe` | `kind` | the full declaration with examples, plus computed `trigger`, `availability`, and `types` (notes and casts for the port types it uses) |
| `kind.preview` | `kind, facts` | the ports and controls for those facts, without placing a node; refuses facts outside the declared ranges |
| `types.describe` | `only?` | per type: `description`, `encoding` with a literal example, `casts` (`lossless\|lossy\|elementwise` per target), `generic` |
| `node.set`, `graph.apply` | unchanged | refuse an unknown choice value with the valid `{value, label}` list |

**Silk:** `silk-tools/src/graph.rs` drops the eager full fetch and gains four tools:
- `find_kinds(query?, class?, only?, limit?, offset?, detail?)`;
- `describe_kind(kind)`;
- `preview_kind(kind, facts)`;
- `press_node_action(id, action, approved?)` (enforces `configure` node access control).

Silk refuses unplaceable kinds from `availability`. Its graph tools (`evaluate`, `read` with `evaluate=true`, and `press_node_action`) refuse `destructive` nodes or nodes with `writes` set (`needs_approval`) unless explicitly overridden with `approved: true`.

## 5. Examples and verification

- **Source.** A one-time script picks 1–3 cases per kind from `samples.json`. It prefers distinct choice values and arrays of 12 elements or fewer, and avoids NaN/Inf and precision-noisy floats. Dynamic kinds also get `facts`. The script is deleted after use: from then on the JSON is the source (A2).
- **Tier 1, `weave-lint`:**
  - examples match the ports, controls and choice values;
  - `facts` lie within `structure.facts`;
  - `effects` agree with `capabilities` (`writes: ["fs"]` needs `fs` for sandboxed providers);
  - `--require-docs` ratchets the description coverage of bundled kinds (baseline file, may only shrink).
- **Tier 2, `weave-lint --run-examples` (in CI):** applies `facts`, runs each example through the kernel, and compares within `tolerance`.
- **SDKs:** Python, TS, C and Rust (with the macros) emit `-2` directly and read `examples` from the node definition.

## 6. Phases

| Phase | Scope | Hand work |
|---|---|---|
| **D0** | Baseline: a fixed headless task set run by Silk against Weave. It covers 2 dynamic kinds, 1 choice-heavy kind, 1 file-writing kind and 1 unavailable plugin kind. Record pass rate, tokens and invalid-parameter errors. Runs on today's in-tree `crates/weave-silk` toolbox. | none |
| **D1** | **Done (2026-12-22).** Contract: `weave-declaration 2.0` promoted to Stable; `weave-node 2.0` Stable; `weave-control 1.1` draft methods; choice tokens (282 values renamed by script, reviewed, `samples.json` and `structures.json` rewritten to match); the index default; `kind.describe` and `kind.preview`; `availability`; SDKs and codegen; Silk's four tools (`find_kinds`, `describe_kind`, `preview_kind`, `press_node_action`) plus runtime `effects` approval gating with `approved=true` override; Silk's `silk-nodes` and the weave-plugins manifests/declarations on `-2`. | low |
| **D2** | **Done (2026-12-22).** Examples from `samples.json` on all 75 bundled kinds, Tier 1 (ports, controls, choices, facts, effects/capabilities, `--require-docs` ratchet) and Tier 2 (`--run-examples`) in `weave-lint`, with CI coverage. | none |
| **D3** | **Done (2026-12-22).** `types.describe` covers built-in types (including `dirpath_list`) plus `weave-plugin 1.3` plugin-declared port types (e.g., `okf_graph`). `structure.facts` and `shape_doc` are populated on all 23 dynamic kinds, and `kind.preview` validates facts (types, ranges, options) before returning the spliced ports and controls. | small |
| **D4** | **Done (2026-12-22).** All 75 bundled kinds have a `summary`, `description`, `aliases`, descriptions on every port, control, option and action, accurate `effects` with matching capabilities for filesystem nodes, and the docs ratchet baseline shrunk to zero remaining entries. | none |
| **D5** | Re-run D0 after each phase and compare. | none |

D1 is the one cross-repo step (Weave, Silk, weave-plugins). D2 and D3 can run in parallel after it.

**Ordering with the main plan:** D1 before M4 (Craie's node kinds), the bobine convert node, and M7. Those all declare kinds, and should be written once, against `-2` and weave-node 2.0.

## 7. Settled (2026-12-21)

1. **Kind names stay** (`NumpyArithmeticNode`). `meta.aliases` with `find_kinds` covers short-name recall. Namespaced ids, if ever, come as a separate mechanical rename after weave-node 2.0 is green.
2. **weave-node 2.0**, not 1.5: A1 refuses `-1`, so a minor would misstate compatibility.
3. **D0 runs now**, on `weave-host`'s headless `weave-control` server and Silk's current graph tools, so the baseline predates D1.

D1 notes:
- **Plugin kind names may be dotted** (`bobine.convert`, `craie.search`): `<plugin>.<name>`, each part an identifier. `weave-lint` WL101 accepts this form, and only for plugin providers. Bundled kinds keep their plain names (point 1).
- **bobine's convert node** is finished on weave-node 1.4 and ported once, mechanically, after D1 lands. It is not rebased onto a moving 2.0 branch. The same applies to any other plugin kind written before D1.
- **Choice-token script.** It asserts that every generated token matches `^[a-z0-9_]+$` and is unique within its control. It rewrites `declarations/*.json`, `samples.json` and `structures.json` in one pass, and fails if any old label is left in any of them.
- **One concept, one token across sibling kinds.** The script takes a shared token table (`std`, `mean`, `true_divide`, …) and uses it in every kind that offers the concept. Labels may differ; tokens may not. D0: `NumpyReductionNode` saves `Std` while the two statistics kinds save `Standard Deviation`, and the model tried `Std` five times on the wrong kind.
- **Choice refusal is the first D1 deliverable** (A3, §4): `node.set`, `param.set` and `graph.apply` refuse an unknown value with the `{value, label}` list. Silk's `list_node_settings` rows carry the options too. In D0, 13 out-of-option values were accepted with `ok=true`, and both failed runs started this way.
- **Display nodes say where their content is.** A kind whose result is a display control, not an output port, says so in `kind.describe` (derived: `reads_as: "control:<name>"`), and Silk's `read_output` refusal names that control. D0: 3 refusals from `read_output` on display nodes.
- **Manual kinds say that evaluation does not press their action.** The derived `trigger` (A4) is `manual` for `*_manual` execution. `kind.describe` and `list_node_settings` state that `evaluate` leaves the action unrun and name the action to call. D0: every `text_file_write` run first tried `TextFileSaveNode`, evaluated it, and wrote nothing.

D4 note:
- **Plugin `effects` are per kind, not per plugin.** bobine's convert node declares `reads: ["fs"]` and a `writes` entry only when its output goes to a file. embroider kinds declare `net: false` and `gpu` when they use it. Silk's approval prompt (§4) relies on this, so a broad plugin-level effect would ask on every call.

## 8. D0 baseline (2026-12-21)

Report: `docs/analysis/agent-eval-D0.md`; harness `tools/agent_eval/`; raw data `tools/agent_eval/results/D0/`. 10 tasks × 3 runs, Silk `v0.6.0` graph tools, `opencode-go` / `deepseek-v4.1-flash`.

| Metric | D0 |
|---|---:|
| Pass rate | 28 / 30 |
| Mean input / output tokens per run | 237k / 3.3k |
| Mean tool calls / wall time per run | 23.7 / 40.6 s |
| `graph.kinds` per run | 1 call, 140 KB (72% of all method bytes) |
| Out-of-option choice values accepted | 13 |
| Tool refusals | 4 |

D5 re-runs the same tasks with the same model and compares these rows. The invalid-parameter count only becomes meaningful once D1's choice refusal exists; until then, count accepted out-of-option values from the traces.

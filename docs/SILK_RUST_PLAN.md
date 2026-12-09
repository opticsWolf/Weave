# Silk in Rust — Detailed Port Plan

*Companion to [`RUST_MASTER_PLAN.md`](RUST_MASTER_PLAN.md) §3.3, §4.2, §5.1–§5.6, Phases 3–5 and §7.1.
Written 2026-11-29 against Python Silk `dev` @ `2cfce43`, Weave `dev_rustify` @ `b20489f`,
OKFgraph `0.16.1`, macrame-db `0.22.0` (`dev/0.23.0` in flight), embroider `0.15.1`,
bobine `0.10.0`, mordant `0.11.0`, gossamer Rust port on `dev_rustify`, Lace-gpui `0.0.12`.*

This plan turns the master plan's Silk chapters into work you can schedule. It goes crate by
crate, then module by module and node by node, with an acceptance gate for each step. Where
the master plan and the code disagree, the code wins. Each such case is written down in §2
and gets a decision.

---

## Contents

0. [How to read this](#0-how-to-read-this)
1. [Ground truth](#1-ground-truth)
2. [Reconciliations with the master plan](#2-reconciliations-with-the-master-plan)
3. [Target workspace](#3-target-workspace)
4. [Runtime model: `SilkRuntime`, threads, async, cancellation](#4-runtime-model)
5. [Wire descriptors (all 22 port types)](#5-wire-descriptors)
6. [`silk-core`](#6-silk-core)
7. [`silk-ledger`](#7-silk-ledger)
8. [`silk-sandbox`](#8-silk-sandbox)
9. [`silk-tools`](#9-silk-tools)
10. [`silk-models`](#10-silk-models)
11. [Sidecars: `llama-server` and `silk-onnx-serve`](#11-sidecars)
12. [`silk-okf`](#12-silk-okf)
13. [`silk-mcp`](#13-silk-mcp)
14. [`silk-acp`](#14-silk-acp)
15. [`silk-nodes`: the reconciled node inventory (40 classes)](#15-silk-nodes)
16. [`silk-gpui`](#16-silk-gpui)
17. [Weave side: `weave-silk`, control namespace, live effects](#17-weave-side)
18. [V6 `.weave` migration](#18-v6-migration)
19. [Testing strategy](#19-testing-strategy)
20. [Milestones and gates](#20-milestones-and-gates)
21. [Risks](#21-risks)
22. [Open questions](#22-open-questions)
- [Appendix A — module-by-module port map (`functions/`)](#appendix-a)
- [Appendix B — node and widget port map (`nodes/`, `widgets/`)](#appendix-b)
- [Appendix C — tool inventory](#appendix-c)
- [Appendix D — hook and event vocabulary](#appendix-d)
- [Appendix E — decision ids carried forward](#appendix-e)

---

## 0. How to read this

- **"Port"** means re-implementing the Python behaviour in Rust. The Python code and its
  design docs (`weave/plugins/silk/docs/`, D1–D93, G1–G22, T1–T11, I1–I12) are the
  specification. Behaviour is preserved unless a row here says otherwise.
- **"Keep"** means the decision carries over unchanged. **"Change"** means Rust lets us do
  better, or the master plan asks for something different; the reason is given.
  **"Drop"** means the Python piece was a workaround for Python or Qt and has no Rust
  equivalent.
- Python paths are relative to `weave/plugins/silk/`. Rust paths are relative to the
  future `opticsWolf/Silk` workspace root unless they start with `crates/` or `apps/`, which means
  Weave's workspace.
- Sizes are measured line counts (`wc -l`). Estimates are the expected Rust size, not
  effort.

The three rules everything below follows (master plan §8):

1. **No Python and no Qt** in any `silk-*` crate. No `pyo3`, no `libpython`.
2. **Silk never depends on Weave crates.** Weave depends on Silk through a pinned git tag.
   The one deliberate exception is a *vendored copy* of the `weave:fn@1.0` WIT file. It is
   checked by hash in both repositories (§2, R3).
3. **Heavy ML C++ lives in sidecar processes.** `onnxruntime` runs in `silk-onnx-serve` or
   `okf serve`, `ggml` in `llama-server`, LadybugDB in `okf serve`. None of them ever runs
   inside `weave-gpui.exe`.

---

## 1. Ground truth

### 1.1 Python Silk, measured

| Area | Files | Lines | Qt? | Becomes |
|---|---:|---:|---|---|
| `functions/` (runtime) | 101 | 36,826 | no | `silk-core`, `silk-ledger`, `silk-sandbox`, `silk-models`, `silk-mcp`, `silk-okf` |
| `functions/tools/` | 19 | 6,603 | no | `silk-tools` |
| `nodes/` | 38 | 16,045 | yes | `silk-nodes` (+ `silk-gpui` for rich bodies) |
| `widgets/` | 15 | 3,704 | yes | `silk-gpui` (most become Lace controls; see Appendix B) |
| `tests/` | 96 | ~25,000 | partly | Rust tests per crate (§19) |
| `docs/` | — | ~10,000 | — | The specification; stays the source of D/G/T/I ids |

There are **40 registered node classes** in 37 node files (Appendix B; `graph_canvas.py`,
`model_picker.py` and `silk_ports.py` hold no node). Two of them, `SilkOnnxEmbedderNode` and
`SilkOnnxRerankerNode`, are deprecated. The master plan's count ("40 legacy classes → 38
kinds + 2 aliases") is right, but its list of target kinds (§5.6) names a different set (see R1).

### 1.2 Python Silk already has more than the master plan assumes

Four things are already built in Python and must be *ported*, not *designed*:

| Thing | Where | Master plan treats it as |
|---|---|---|
| Steer / queue / interrupt / soft stop / force stop / clear, as a tree of per-worker controls | `functions/run_control.py` (265), `EventSteered` (`run.steered`), `widgets/run_queue.py`, `nodes/prompt.py` | new in §4.2/§5.6 |
| A 4-way decision strip and a cross-graph decision inbox | `widgets/decision_strip.py`, `widgets/decision_inbox.py`, `functions/decision_registry.py` (D59) | new in §5.6 |
| A grant manager | `widgets/grant_manager.py`, `functions/grants.py` | new in §5.6 |
| A transcript tree designed on macrame | `docs/TRANSCRIPT_LEDGER_PLAN.md` (T11), not built yet | `SessionStore` in §5.5 |

The design rule *"Runs are atomic (no mid-run input)"* in `docs/architecture/18-design-rules.md`
and §5 of `05-lifecycle-and-failure-semantics.md` is **out of date**. `RunControl` made runs
steerable. In the Rust port that rule is retired and replaced by the one `RunControl`
already follows: *input joins a run only at a step boundary* (§6.4).

### 1.3 Sibling crates, measured

| Crate | Where | Version | Async? | What matters for Silk |
|---|---|---|---|---|
| `macrame-db` (lib name `macrame`) | `Python/Macrame` (`dev/0.23.0`) | 0.22.0, MSRV 1.88 | **tokio**, libsql 0.10 | `Database::open*`, `upsert_concept(_superseding)`, `assert_edge`/`retire_edge`, `WriteBatch` (atomic), `kv_*`, `blob_put/get/stat`, **`Branch`/`fork`/`fork_at`/`fork_after`**, `ReadPlan`, `CancelToken`, `TraversalBuilder`, vector search |
| `okfgraph` | `Rust/OKFGraph` (`dev_0.16.1`) | 0.16.1, MSRV 1.88 | sync core; tokio in `server`/`cli` | `server::client::{OpHttpClient, discover, discovery_file}` already exist; ops dispatched by name (`ops::call`); **`lbug` (LadybugDB) and `rusqlite` (bundled) are not optional**; default features pull `embroider` + `ort` |
| `embroider` | `Python/embroider` (`dev_silk`) | 0.15.1 | sync | `JinaV5`, `gemma`, `rerank`, `vision`, `decide`/`decider2b`/`laya` (System-1), `SessionPolicy`, `cuda_available`; PyO3 is opt-in |
| `bobine` | `Rust/bobine` (`main`) | 0.10.0 | sync | `converter`, `pipeline`, `excel`, `jats`, `hub_cache`, OCR; PyO3 is opt-in |
| `mordant` | `Python/mordant` (`main`) | 0.11.0 | sync | Markdown → HTML for chat rendering and the Plan Viewer (T6 floor) |
| `gossamer` (Rust port) | `Rust/gossamer` (`dev_rustify`) | crates at 0.1.0; `gossamer-web` 0.11.1 | mixed | Mid-port. Ships a `gossamer-mcp` binary; `fetch-service-rs`, `search-service-rs`, `guard-service-rs` (SSRF) are `rlib` |
| `rmcp` | crates.io | `=3.11.0` (pinned by okfgraph) | tokio | MCP client and server |
| `agent-client-protocol` | crates.io | latest at Phase 3 start | tokio | ACP server and client |
| Lace-gpui | `Rust/Lace-gpui` (`main`) | 0.0.12 (`4f538b6`) | — | `with_accent`, docks, every widget |

### 1.4 Rust Weave already provides

| Seam | Where | State |
|---|---|---|
| Namespace dispatch on the control session | `crates/weave-control/src/native.rs:112` `register_namespace(prefix, handler)` | **done**; tested with `"silk"` |
| Live mid-compute effects | `crates/weave-core/src/node.rs` `Context::{display, stream, progress}`, `LiveFrame` over `mpsc` | **done** (§4.2 item 1) |
| `pulse(port, payload)` | `node.rs:498` | **done** |
| `weave-gpui-ext` | `ControlRenderer`, `BodyRenderer` (`BelowForm` / full body), `DockExtension`, `ExtensionHost::{set_param, press_action, call_control, set_status}`, opaque fallbacks | **done** (M3b); `weave-gpui` depends on it |
| `weave:fn@1.0` | `crates/weave-contracts/contracts/weave-fn/1.0/fn.wit`, `WasmFunctionNode` | **frozen**, Phase 2c done |
| `Declaration.supersedes` | `crates/weave-core/src/declaration.rs:196` | **done** |
| V6 graph loading | `weave-core/src/serial.rs`, fixture `weave-control/tests/fixtures/v6_suites.weave` | done for stdlib/NumPy/Polars/Veil; Silk not yet |
| `--legacy` | `weave-gpui --legacy` runs Python Weave offscreen | the only way to run Python Silk today |

---

## 2. Reconciliations with the master plan

Each row is a place where the master plan, the Python code and the sibling crates disagree.
Each gets a decision, so the later sections can rely on it.

### R1 — The node inventory in §5.6 is not Silk's node inventory

§5.6 lists ~38 target kinds. About half of them do not exist in Python Silk: `OpenAI`,
`Anthropic`, `Gemini`, `Ollama`, `ModelRouter`, `OKFIngest`, `OKFQuery`, `OKFTools`,
`Memory`, `SubAgent`, `GraphInvoke`, `Map`, `VerifyGate`, `HumanGate`, `Debate`,
`ContractNet`, `ToolLoader`. Meanwhile about a dozen real classes are missing from it:
`SilkOpenCodeGoNode`, `SilkOpenCodeZenNode`, `SilkEndpointNode`, `SilkModelNode`,
`SilkHFCacheNode`, `SilkHFDownloadNode`, `GGUFLNode`, `JevLoaderNode`, `PoolMonitorNode`,
`SilkTaskNode`, `SilkWorkerNode`, the four document converters, and `SilkConverterSettingsNode`.

**Decision.** Phase 5 targets **parity with the 40 real classes**: 38 Rust kinds plus 2
`supersedes` aliases (the table is in §15). The §5.6 kinds that are new become a separate,
later milestone (**M-S10 "new topologies"**, §20). They are built on the same runtime but do
not gate the Python retirement. A user's existing graphs only need the 40.

### R2 — "Runs are atomic" vs. queue / steer / interrupt

See §1.2. **Decision.** Port `RunControl` as it is (§6.4). Retire design rule 18 and replace
it with *"input joins a run only at a step boundary: after a tool batch, or in place of the
final answer"*. That rule is exactly what `_take_steering` in `agent_loop.py` does, so the
loop still has no inbox in the middle of a step. Update Silk's `18-design-rules.md` and
`05-lifecycle…` when Phase 3 lands.

### R3 — Silk must not depend on Weave, but must speak Weave's contracts

`silk-nodes` has to produce `weave-declaration-1` declarations. `silk-tools` has to load
`weave:fn@1.0` components. Both contracts live in `crates/weave-contracts`.

**Decision.**

- **Declarations are JSON, not types.** `silk-nodes` builds each kind's declaration as a
  `serde_json::Value` that follows `weave-declaration-1`. A schema copy lives at
  `silk-nodes/contracts/weave-declaration-1.schema.json`. A test validates every Silk
  declaration against that schema. `weave-silk`, on the Weave side, parses them with Weave's
  own `Declaration` type and fails its test if any one does not parse. A drift then breaks
  CI in both repositories, not a user's graph.
- **WIT is vendored.** `silk-tools/wit/weave-fn/1.0/fn.wit` is a byte copy. A test in each
  repository checks the copy's SHA-256 against a constant (`WEAVE_FN_1_0_SHA256`). Weave's
  `weave-contracts/tests/revisions.rs` already freezes revisions this way. A changed WIT is
  a new revision (`1.1`), never an edit. *Alternative:* move the frozen contract files
  (WIT, declaration schema) into a tiny repository of their own, `opticsWolf/weave-contracts`,
  that both Weave and Silk depend on by tag. That removes the copy, at the cost of one more
  repository and tag to release. Worth it once there are more than two contract files.
- **Kernels are Silk's own trait.** `silk-nodes` defines `SilkKernel` (§15.2), which mirrors
  `weave_core::Kernel` without depending on it. `weave-silk` (~300–600 lines) adapts it.

### R4 — The `okfgraph` crate cannot be linked into `weave-gpui.exe` as it is

`okfgraph` 0.16.1 depends unconditionally on `lbug =0.22.1` (LadybugDB, C++) and on
`rusqlite` with `bundled`. Its default features also add `embroider` + `ort`.
§5.4.1 wants "compile-time control & registry sharing (in-process crate)". Taken literally,
that links LadybugDB and possibly ORT into the GUI, which breaks rule 3.

`rusqlite` is used only by `producers.rs` (the SQLite source producer behind
`okf produce --from sqlite` and `Router::sync`), so it gets its own feature rather than
riding on `store`. The model tables live in `embroider::acquire`, and embroider 0.15.1
makes `ort`, `tokenizers` and `hf-hub` required, so embroider needs an ORT-free
`registry` feature as well.

**Decision.** Ask OKFgraph for a **feature split in 0.17**. The full requirement list
(features, typed op contract, async client, daemon lifecycle, leases, token, lanes,
release binaries) is in [`OKFGRAPH_INTEGRATION_PLAN.md`](OKFGRAPH_INTEGRATION_PLAN.md)
(OKF-1 … OKF-12). The core of it:

```toml
[features]
default         = ["store", "embed", "external", "vision", "producer-sqlite"]
meta            = []                         # settings, model/space metadata, op types, errors
client          = ["meta", "dep:reqwest"]    # async OkfClient + discovery
store           = ["meta", "dep:lbug"]       # LadybugDB: only okf serve / CLI
producer-sqlite = ["store", "dep:rusqlite"]  # okf produce --from sqlite, sync
```

`silk-okf` depends on `okfgraph = { version = "0.18", default-features = false, features = ["client"] }`.
The vendored fallback is no longer needed: OKF-1 to OKF-4 shipped in 0.17.0.

**Status (2026-11-29).** Decided: the split is made upstream in OKFgraph first, not
vendored. OKF-1 is implemented on okfgraph branch `dev_0.17.0`: features `meta`, `client`
(async `OkfClient` + discovery), `client-blocking`, `store`, `producer-sqlite`; `cli`/`server`
imply `store` + `client-blocking`; a disabled feature answers the new closed-set code
`FEATURE_DISABLED`. `scripts/check_client_tree.py` (in CI) proves the `client` and meta-only
builds link no lbug, SQLite, ORT, embroider, bobine, image codecs or axum. OKF-3 is done on the
same branch: typed op contract `okf-ops/1`, `OkfClient::call`, contract check on `connect`, and
recorded fixtures in `tests/contract/okf-ops-1/` that `silk-okf` will run too. OKF-4 is done
too: typed jobs (`submit_job`, `job`, `cancel_job`, `jobs`). So are the OKF-6 basics:
`--port 0`, an atomic versioned discovery record, exit code 3 plus a JSON stderr line when
locked, and shutdown that cancels jobs. OKF-8's settings file (`--settings`) and its
schema (`okf settings --schema`, `meta::settings::schema()`) are done, and so are the `/health`
`pins` report, typed pin refusals (`db_pin`/`engine_pin`) and the external API document. OKF-2
is done: embroider 0.16.0 (published) has a `registry` feature, and `okfgraph::meta::models`
lists models from it without ORT. OKF-8's lane A/B/C parity test passed (okfgraph
`tests/lane_parity.rs`): lane B ran against `python -m embroider.serve` 0.16.0 and lane A
versus lane B gave `abs = 0`; lane C ran on llama-server b10715 with a jina-v5-text-nano
GGUF. On 2026-12-01 lane B was re-run against Silk's Rust `silk-onnx-serve` (okfgraph 0.18.1,
embroider 0.16.1): same space pin, `abs = 0` over 42 rows. 0.18.0 (OKF-5 jobs, OKF-6
leases, OKF-7 token, OKF-9) was released on 2026-11-30.

### R5 — Two SQLite copies in one binary

`macrame` uses **libsql 0.10**, which bundles libsql's SQLite fork. The master plan's
`silk-ledger` also lists **`rusqlite` `SqliteTaskStore`**, and `okfgraph` uses `rusqlite`
`bundled` (avoided by R4). Two statically linked SQLite builds in one executable can clash
on `sqlite3_*` symbols, or link and then disagree at run time (two allocators, two global
configs).

**Decision (made 2026-11-29): macrame is the only task store.** `SqliteTaskStore` is not
ported. The Python fallback existed because `macrame-db` was an optional wheel; in Rust it
is always there.

- D66's rule "choose a backend loudly" stays. With no ledger file, the task tools refuse
  with an error that says how to fix it. There is no silent fallback.
- A one-shot importer (`silk-cli migrate tasks <db>`) reads old `.silk/tasks.db` files
  through `macrame`'s own SQLite connection, using plain SQL, and writes a task ledger.
- `deny.toml` bans `rusqlite` and `libsqlite3-sys` from every `silk-*` crate's tree, so a
  second SQLite cannot come back by accident (for example through okfgraph, see R4). No
  link spike is needed.

### R6 — macrame gives the transcript store branches for free

The T11 design (`TRANSCRIPT_LEDGER_PLAN.md`) builds a tree with `PARENT` edges and a
superseded `head:<conv>` concept, because the Python binding exposed only concepts and
edges. The Rust crate exposes **`Branch`, `BranchId`, `fork`, `fork_at`, `fork_after`,
`BranchView`, `Divergence`**, plus content-addressed **blobs** and **kv**.

**Decision.** Keep T11's data model as the logical model, because its ids are what the UI
and ACP `session/load` see. Implement **fork** with macrame branches where that is cheaper
(an in-place fork = `fork_after(msg)`), and **rewind** as a superseding `head`, exactly as
T11 says. Use `blob_put` for content over the threshold (T11 §6) and for *every* tool result
(this answers T11 open question 2: always blob tool results, so purge can remove them).
See §7.4.

### R7 — gossamer is published (`gossamer-web 0.14.0`)

`gossamer-web` `0.14.0` (`lib` name `gossamer`, `MIT OR Apache-2.0`) is now published on
crates.io from `opticsWolf/gossamer` `main` with full pure-Rust search, research,
check-sources, HTML inspection, document extraction, resource-store, downloader, and SSRF
guard support.

**Decision (updated 2026-12-05):** Skip the temporary `gossamer-mcp` sidecar hop and wire
the six web tools (`web_search`, `research_by_category`, `check_sources`,
`inspect_html_page`, `extract_document`, `web_download`) directly in-process in
`silk-tools/src/web.rs` against `gossamer-web = "0.14"` as **Wave 2 of `Silk v0.2.1`**
(right after `#1`/`#2`/`#5` land, before tagging `v0.2.1` and fast-forwarding `main`). The
tool names, schemas, and `External` (`web_download`: + `Mutating`) floors stay unchanged.

### R8 — "~45 built-in tools" is ~84

Counting `name=` registrations gives **84 tools** (Appendix C). Fifteen of those are
language toolchain wrappers (`cargo_*`, `ruff_*`, `mypy_check`, `radon_*`, `maturin_*`,
`run_python`, `weave_lint_check`, `test_filter`).

**Decision.** Port every non-toolchain tool by name (69). The toolchain wrappers become one
generic engine (`ToolchainSpec` + `ToolchainCommand`, §9.4). The *presets* `cargo`, `ruff`,
`mypy`, `radon`, `maturin`, `python`, `weave-lint` re-register the same 15 tool names and
schemas, so a V6 role that allows `cargo_check` still works.

### R9 — The 24 private Weave hooks become control calls

`functions/weave_contract.py` lists 24 Weave internals that Python Silk reaches into
(`G20`, D83). In Rust there is no reaching in: every one becomes a `weave-control` method,
called through `WeaveControlClient` (§9.6). The table is in Appendix A, row `weave_contract`.
Three of them have no control method today and need one in Weave (§17.3).

### R10 — "Deliberately not planned" needs a new edition

`OPEN_TOPICS.md` declines a durable session runtime, steering queues and continuable
subagents. Since then: steering exists (R2), T11 designs the transcript tree, and the master
plan adds ACP `session/load`. **Decision.** In Rust these move to *planned*, in this order:
transcript record (Phase 3), resume / rewind / fork (Phase 3), ACP load (Phase 3), and
continuable subagents (M-S10, built on resume). Token metering stays declined.
Silk's `OPEN_TOPICS.md` gets the edit with Phase 3.

### R11 — The model layer is not one pool any more

The master plan's `ModelHandle { route: Pool | Endpoint | Chain }` matches D45 (N named
backends) and D89 (a handle may name its successor, i.e. a fallback chain). The real
`model_handle` also carries `model_alias` / `model_path`, the pool session for D47
affinity, and pricing (D88/D90). **Decision.** Adopt the master plan's shape plus those
fields (§5).

### R12 — The thread model changes; the guarantees do not

Python: a synchronous generator loop, one `asyncio.run` per tool batch, `threading.Event`
for decisions, and a Qt queued signal to reach the GUI thread. Rust: one shared multi-thread
**tokio** runtime, the loop as an async task that produces a `Stream<Item = StreamEvent>`,
`tokio::sync` primitives, and a channel to the GPUI foreground. The invariants I1–I12 are
unchanged and are tested first (§19). §4 has the mapping.

---

## 3. Target workspace

### 3.1 Layout (`opticsWolf/Silk`, `main` after cutover)

```text
Silk/
├─ Cargo.toml                 # [workspace], resolver 2, MSRV 1.88 (macrame, okfgraph)
├─ rust-toolchain.toml        # pinned stable, same as Weave
├─ deny.toml                  # cargo-deny: no pyo3, no qt, no ort/lbug outside the allow-list
├─ crates/
│  ├─ silk-wire/              # NEW (not in §3.3): port descriptors, StreamEvent, AgentMessage, ids
│  ├─ silk-core/              # loop, engine trait, compaction, RunControl, decisions, hooks, limits
│  ├─ silk-ledger/            # macrame: tasks, history, transcript, cost; EventSink; SpillStore
│  ├─ silk-sandbox/           # FileGrants, cap-std, locks, env scrub, ApprovalFloor, SuitePins
│  ├─ silk-tools/             # Tier 1 tools, WASM ToolLoader, WeaveControlClient, toolchains
│  ├─ silk-models/            # HTTP/SSE clients, gguf_meta, llama pool, HF, classifier, ensemble
│  ├─ silk-mcp/               # rmcp client, supervisor, aggregator, reach audit
│  ├─ silk-okf/               # okfgraph meta/client, daemon manager, lanes
│  ├─ silk-acp/               # agent-client-protocol server + client
│  ├─ silk-runtime/           # NEW (not in §3.3): Arc<SilkRuntime>, the actors, wiring of all of the above
│  ├─ silk-nodes/             # SilkKernel trait, 39 kinds, declarations, V6 migration
│  └─ silk-gpui/              # gpui-kit + lace views behind SilkUiBackend
├─ bins/
│  ├─ silk-onnx-serve/        # axum sidecar: embroider + bobine
│  └─ silk-cli/               # silk run | acp | mcp-check | models | migrate | ledger
├─ wit/weave-fn/1.0/fn.wit    # vendored, hash-checked (R3)
├─ contracts/weave-declaration-1.schema.json   # vendored, hash-checked (R3)
├─ fixtures/                  # recorded transcripts, V6 graphs, fake model scripts
└─ docs/                      # the Python docs move here; ARCHITECTURE rewritten per crate
```

Two crates are added to the master plan's list:

- **`silk-wire`** holds only `serde` types: port descriptors, `StreamEvent`, `AgentMessage`,
  `RunId`/`SessionId`/`NodeUid`, and `ToolCall`/`ToolResult`. Every other crate and
  `weave-silk` share it, and it compiles in seconds with no tokio. Without it, `silk-nodes`
  would pull `silk-core` into every consumer just to read a port type.
- **`silk-runtime`** owns `Arc<SilkRuntime>` (§4). If that lived in `silk-core`, the core
  would depend on models, MCP, OKF and the ledger, and could no longer be tested with a fake
  engine alone.

### 3.2 Dependency graph (arrows point at dependencies)

```text
silk-wire  ◄── silk-core ◄── silk-sandbox ◄── silk-tools ◄──┐
   ▲  ▲           ▲  ▲            ▲                       │
   │  │           │  └── silk-ledger ◄────────────────────┤
   │  │           └───── silk-models ◄────────────────────┤
   │  │                  silk-mcp ◄───────────────────────┤
   │  │                  silk-okf  ◄──────────────────────┤
   │  │                                          silk-runtime ◄── silk-acp ◄── silk-cli
   │  └──────────────────────────────── silk-nodes ◄──────┘          ▲
   └──────────────────────────────────── silk-gpui (SilkUiBackend)   │
                                                 silk-onnx-serve (embroider, bobine, axum)
```

- `silk-core` depends only on `silk-wire`, `tokio` (sync, time, rt), `futures`, `serde`,
  `thiserror` and `tracing`.
- `silk-sandbox` depends on `silk-core` only for the `ApprovalFloor` and decision traits.
- `silk-gpui` depends on `silk-wire` plus `gpui-kit` / `lace-gpui` / `lace-widgets`, and
  talks to the runtime only through the `SilkUiBackend` trait (§16). Weave implements that
  trait in `weave-silk` over `ExtensionHost::call_control`, so Silk's views never see
  `SilkRuntime` directly. That keeps them testable with a fake backend, as Weave's shell
  tests are.
- `silk-onnx-serve` is the only crate that links `embroider` (and so `ort`). It is a binary;
  no library crate depends on it.

### 3.3 Workspace dependency pins

```toml
[workspace.dependencies]
tokio        = { version = "1", features = ["rt-multi-thread", "sync", "time", "macros", "process", "fs", "io-util", "signal"] }
futures      = "0.3"
serde        = { version = "1", features = ["derive"] }
serde_json   = { version = "1", features = ["preserve_order"] }   # same as Weave: key order is visible in forms
schemars     = "1"
thiserror    = "2"
tracing      = "0.1"
reqwest      = { version = "0.12", default-features = false, features = ["json", "rustls-tls", "stream"] }
eventsource-stream = "0.2"
macrame-db   = "0.22"            # lib name `macrame`; floor 0.22 as Python Silk's pyproject
okfgraph     = { version = "0.18", default-features = false, features = ["client"] }   # R4; 0.17 client sends no token, a 0.18 daemon answers 401
rmcp         = { version = "=3.11.0", features = ["client", "transport-child-process", "transport-streamable-http-client"] }  # same pin as okfgraph
agent-client-protocol = "*"      # pinned exactly at Phase 3 start
wasmtime     = { version = "<same as Weave Cargo.toml>" }   # one wasmtime in weave-gpui.exe
wasmtime-wasi = { version = "<same>" }
cap-std      = "3"
similar      = "2"
ignore       = "0.4"
grep-searcher = "0.1"
grep-regex   = "0.1"
globset      = "0.4"
sha2         = "0.10"
uuid         = { version = "1", features = ["v4", "v7", "serde"] }
time         = { version = "0.3", features = ["serde", "formatting", "parsing"] }
gpui-kit     = "=0.8.0"          # = Weave's pin (version-pin invariant §3.1)
lace-gpui    = { git = "https://github.com/opticsWolf/Lace-gpui", tag = "v0.0.12", features = ["gpui-kit"] }
lace-widgets = { git = "https://github.com/opticsWolf/Lace-gpui", tag = "v0.0.12" }
mordant      = { version = "0.11", default-features = false, features = ["std", "html-entities", "footnotes", "math", "emoji"] }
embroider    = "=0.16.0"         # silk-onnx-serve only; okfgraph pins =0.16.0, and lane B abs=0 parity needs both on the same embroider
bobine       = "0.10"            # silk-onnx-serve only
axum         = { version = "0.8", default-features = false, features = ["json", "tokio", "http1"] }
```

**Pin invariants**, checked by a `cargo xtask pins` step in CI, in both repositories:

1. `wasmtime`, `gpui-kit`, `lace-gpui`, `lace-widgets`, `serde_json` (with `preserve_order`)
   and `tokio` resolve to the same versions in `Silk/Cargo.lock` and Weave's
   `Cargo.lock`. Otherwise Cargo builds two copies into `weave-gpui.exe`.
2. `cargo tree -p silk-runtime -e normal` shows no `ort`, `lbug`, `pyo3`, `qt*` or `llama*`.

### 3.4 Features

| Crate | Feature | Effect |
|---|---|---|
| `silk-tools` | `wasm` (default) | WASM `ToolLoader` (wasmtime) |
| `silk-tools` | `web-inproc` | gossamer library tools instead of MCP (R7) |
| `silk-models` | `local` (default) | `llama-server` pool, `gguf_meta`, HF cache |
| `silk-okf` | `vendored-okf-meta` | removed: no longer needed, OKF-1 to OKF-4 shipped in okfgraph 0.17.0 (R4) |
| `silk-gpui` | `gpui-fast` | forwards to `gpui-kit/gpui-fast`, as `weave-gpui` does |

`silk-runtime` has no `acp` feature: `silk-acp` depends on `silk-runtime` (§3.2), so a feature
pulling `silk-acp` into it would be a cycle. `silk-cli` depends on both, which is what gives
one binary with `silk-cli acp`, and `silk-nodes` holds the runtime without linking an ACP
server.

---

## 4. Runtime model

### 4.1 `SilkRuntime`

One per process, created lazily by the first Silk node (in Weave) or by `silk-cli`. Shared
as `Arc<SilkRuntime>`. It owns every live OS resource. Port values only *name* things in it
(§5).

```rust
pub struct SilkRuntime {
    rt: tokio::runtime::Handle,          // Weave's shared runtime if it has one, else our own
    pub config: RuntimeConfig,           // dirs (~/.weave/silk), limits, secrets path
    pub secrets: SecretResolver,         // D22: by name, from env / ~/.weave/silk/secrets.json
    pub models: ModelRegistry,           // ClientPool (HTTP) + LlamaPoolManager (sidecars)
    pub onnx: OnnxSidecarManager,        // silk-onnx-serve processes, refcounted by model
    pub okf: OkfDaemonManager,           // one okf serve per canonical db path
    pub mcp: McpSupervisor,              // a tokio task per (node_uid, server_id)
    pub ledgers: LedgerRegistry,         // one macrame Database per canonical path
    pub tools: ToolCatalog,              // native tool factories + loaded WASM components
    pub runs: RunRegistry,               // RunId -> RunHandle (control tree, decisions, events)
    pub decisions: DecisionRegistry,     // D59: every open decision in the process
    pub grants: GrantStore,              // D35/"don't ask again", ~/.weave/silk/grants.json
    pub pins: SuitePins,                 // D3 build pins
    pub weave: Option<WeaveControlClient>, // set by weave-silk; None under silk-cli
    pub sink: EventSink,                 // redacted JSONL, T7/D85
    shutdown: CancellationToken,
}
```

**Lifecycle.** `SilkRuntime::shutdown()` runs on Weave's window close and on `silk-cli` exit.
It cancels every run with a force stop, then denies every open decision (D36/D38), then
closes MCP sessions, then stops sidecars (Job Objects make this certain even after a crash,
§11), then flushes the ledgers. Each step has a time bound (2 s for MCP, 5 s for sidecars),
then moves on.

**As built (Silk `c4112c7`, 2026-12-02; onnx sidecars, durable grants and their review fixes `2878ccd`, 2026-12-03).**
`crates/silk-runtime` holds the existing managers
(`ModelRegistry` with `LlamaPoolManager`, `OkfDaemonManager`, `McpSupervisor`,
`LedgerRegistry`, `GrantStore`, `WeaveControlClient`, secrets as `Arc<dyn SecretResolver>`)
and adds `OnnxSidecarManager`, `RunRegistry`, `DecisionRegistry` and `ToolCatalog` (lifted
out of `silk-acp`); `silk-acp` and `silk-cli` run on it. Differences from the struct above:
- **`onnx` is built** (`silk-runtime::onnx`), on the four decisions the earlier note listed
  as open:
  - *the refcount key* is the device the host **resolved** — `cpu`, `cuda` or `dml`, never
    `auto`. The first `OnnxDevicePolicy::Auto` starts a host with `--device auto`, reads
    `"device"` from `GET /health`, caches it in a `OnceLock<OnnxDevice>` and files the
    process under that device; every later `auto` request and every explicit
    `Cpu`/`Cuda`/`Dml` one shares it. The cold `auto` resolution is serialized
    (`Inner::cold_auto`), so racing `auto` requests start one host, not two. A host is filed
    under the device it reports (`Incoming::device()`), never under the device the caller asked
    for, so a CPU host cannot take the CUDA slot. A `/health` answer with an unknown `device`
    is refused rather than read as CPU;
  - *where the executable is* is in this order: `OnnxConfig::exe` (a test's), else
    `SILK_ONNX_SERVE` (a variable pointing at nothing is an error, not a fall-through),
    else `<exe_dir>/`, `<exe_dir>/sidecars/` and — for a `cargo test` binary in `deps` —
    `<exe_dir>/../`, else `<root>/bin/`, else `PATH`;
  - *which build* is pinned twice: `<bin> --version` must report `embroider 0.16.1`
    (`EXPECTED_EMBROIDER_VERSION`) before a process is bound, and its `/health` must agree
    afterwards, because a host on another embroider serves other vectors and every `space`
    a graph pinned would be a lie;
  - *how it starts* is `Starting` claimed under the slot lock and run outside it, so
    `status()` and the teardown never wait behind a start (up to `START_TIMEOUT`, 60 s).
    Other callers wait on the slot's `changed` watch. A ticket stops a late start from
    adopting a slot someone else took over. A start fails as soon as its child exits
    (`try_wait` in `wait_health`), and a `--version` probe that exits non-zero is an error.
    The child's stdout is drained after the `{url, pid}` line. A `Ready` slot checks
    `try_wait()` before it hands out a lease, so a crashed host is replaced rather than
    served;
  - *how it stops* is `Ready -> Draining` under the slot lock (a caller that arrives then
    waits and starts fresh). Then come `POST /admin/shutdown` with a per-host bearer token
    (`--token-stdin`, 64 hex characters, never logged and never in a status row) and the
    host's stdin closed, then `child.wait()`, then the Job Object / process group and a
    reaped kill. All of this runs inside one budget: the courtesy call gets
    `min(1 s, budget/2)`, and a 250 ms reserve is always left for the kill. Once
    `shutdown()` starts, the manager is closing: new leases answer `ShuttingDown`, a start
    in flight kills its child, and `kill_all()` kills and reaps whatever the bound cut
    short, so nothing is left in `Draining`. Leases (`ensure_model`, `ensure_converter`) refcount the process;
    `release()` unloads the pin and the last lease arms `onnx_idle` (600 s), which the
    manager owns because hosts are started with `--idle 0`. A lease dropped without
    `release()` still gives its pin back: `Drop` spawns the same release on the runtime's
    handle. `ensure_model` answers `endpoint = {url}/views/{handle_id}/v1`, which is
    okfgraph lane B's `endpoint_url`. Handle ids are `view-{n}`, never `v{n}`:
    okfgraph's `ExternalReranker` strips `/v1` repeatedly (`trim_end_matches`), so
    `.../views/v1/v1` would have lost the handle.
  - The host is the two-tier pool `Engine` (`model_id, revision, precision, max_length`) +
    `View` (`+ dim`), so views of one model at different widths share one session. One
    lock (`Loaded`) holds both maps and both refcounts, so a pin, a new view and a retire
    are each one decision, and an engine is removed only by `Arc::ptr_eq`. An `embedder` and
    its `vision` partner are two models, so they share the **process**, not a session. Each
    takes its own lease and handle: `image_endpoint_url = {url}/views/<vision_handle>/v1`.
    A handle's `/v1/models` lists exactly its own row, because okfgraph's clients read row
    0 only. The child is in a Job Object on Windows (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`,
    so a Silk that crashes does not leave VRAM held) and in a process group on Unix. On
    every OS it also stops itself when its stdin reaches EOF: the manager keeps the
    `--token-stdin` pipe open for the child's whole life. This replaced
    `PR_SET_PDEATHSIG`, which on Linux follows the spawning OS thread, not the process.
    `kill_on_drop` covers a start that unwinds before the announcement.
- **`sink` is a factory** (`SilkRuntime::run_sink()`): `RunSink` writes one file per run, so
  one shared sink would mix runs. **`pins`** is read through the catalog's `PinStore`, so
  there is one pins file. **`shutdown`** is the run registry's closing flag (no
  `tokio-util`).
- **`grants` is durable** (`RuntimeConfig::grants()`): `~/.weave/silk/grants.json`
  (`RuntimeConfig::grants_file`), Python's file byte for byte, through
  `silk_sandbox::open_grant_store_at` — an advisory `grants.json.lock` around a
  same-directory temp-file rename, and an `mtime + len` cache that reloads when another
  writer (the UI, Python Silk) moves the file. The cache remembers a stamp only after a read
  that worked, and trusts it only once it is 2 s old, so neither a torn read nor a
  same-length edit in one tick can stick. A `version > 1` is read as empty and never
  downgraded. A non-integer `version` or a non-list `grants` counts as corrupt. A corrupt
  file is kept as `grants.json.corrupt.<secs>-<seq>`, and only when a write replaces it.
  Keys fold case on Windows, while the file keeps the canonical spelling. `Floor::Load` is refused in
  `GrantStore::covers_scoped` as well as at the ask (defence in depth, D77), so a grant typed
  into the file by hand still prompts. Grants are keyed by
  `silk_sandbox::project_key` (the resolved project root, D10), which
  `SilkRuntime::toolbox` binds with `ToolBox::with_project` — and the same call adds
  `config.root` to the sandbox's protected directories, so no tool can write the gate that
  guards it (D34). The same goes for `grants_file`, `pins_file` and `secrets_file` (and the
  grants lock) when they are configured outside the root (`RuntimeConfig::state_paths`). A
  subtree that contains a protected directory cannot be moved or deleted, so moving `~/.weave`
  cannot carry the state directory out of its protection. A `RunRegistration` holds a
  `silk_core::toolbox::RunGrantGuard`, and `RunRegistry::unregister` clears the run's grants
  under the registry lock, so `AllowRun` dies with the run whether it ends, errors, cancels
  or is simply dropped. A registration whose entry is already gone disarms its guard, so a
  late drop cannot clear the grants of a successor that reuses the id.
- **Runs.** `runs.start(spec)` returns a `RunRegistration`; its `spawn(lp, input)` gives the
  loop the registry's own `RunControl`, so a stop or the teardown always reaches it. Dropping
  the registration unregisters the run. `start` refuses a live id (`AlreadyRunning`) and
  anything once the teardown has begun (`ShuttingDown`).
- **Decisions.** The registry is an `Answerer`; a ticket whose run stopped withdraws its
  question (a deny), and the inbox lists questions in the order asked.
- **Tools.** `silk-tools` caches a `CompiledComponent` per (name, digest) and binds the
  preopens per sandbox on each load, with the pin and quarantine checked every time.
- **Shutdown** runs the five steps with bounds (runs 2 s, decisions 1 s, MCP 2 s, sidecars
  5 s, ledgers 5 s) and returns a `ShutdownReport`; a second call returns the first report.
  `shutdown_blocking()` serves Weave's window close. The sidecar step stops the llama pools,
  the `silk-onnx-serve` hosts and the `okf` leases **concurrently** (`tokio::join!`) inside
  its bound, and its detail names each count (`"0 llama pool(s) stopped; 1 onnx sidecar(s)
  stopped; …"`). `status()` is a serde snapshot of every manager for
  `silk.runtime.status`, including one `OnnxRow` per host and, under `grants`, the file
  plus every `Grant` record (project-scoped) beside the tool names it always carried.
- **Pins.** `cargo xtask pins` checks §3.3 invariant 2 for `silk-runtime` by name.
- **Open items and known limits** (from the 2026-12-03 review; come back here before they
  matter):
  - *Vision partner space vs. a pinned `max_length`.* A vision handle's
    `text_partner_space` uses the partner's **registry** token ceiling, not the
    `max_length` of the text lease its vectors are compared with: one view cannot see
    another lease. Silk opens both leases from the same defaults, so they differ only when
    a caller pins both with an explicit `max_length`. Then okfgraph's image pin would name
    a space the text host does not serve. The fix would be for `/admin/load` on a vision
    slot to take the partner's `max_length`. See the comment in
    `bins/silk-onnx-serve/src/identity.rs` (`text_partner_space`).
  - *okfgraph's `/v1` trim.* This needs nothing on Silk's side: handles are `view-{n}`. The
    okfgraph one-line fix is filed under OKF-8 in `OKFGRAPH_INTEGRATION_PLAN.md`.
  - *No Linux check on a dev machine.* There is no C cross toolchain here, so Linux is
    first checked in CI. The 2026-12-03 fixes needed two CI rounds, both for test-only Unix
    issues (shell quoting, exit-status wording, zombies; a Windows-only path prefix).
  - *Closed:* M7's last window (a lease retaken while `release()` runs) is gone. `store`
    reads `stop` under the slot lock and hands back what it refuses (Silk `8cbc497`).

### 4.2 Actors

Each manager is an *actor*: a tokio task that owns its state, plus a cheap `Clone` handle
that sends it commands over an `mpsc` channel and gets answers back on a `oneshot`. That
gives three things:

- No lock is ever held across an `.await`, so a slow sidecar start cannot block a decision.
- A manager restarts cleanly. If its task panics, the handle gets an error, and the
  supervisor in `SilkRuntime` restarts the task (G6: "the pool has no recovery when the
  server dies" is closed by this).
- The state of every manager can be reported (`silk.runtime.status`) without stopping it.

| Actor | Owns | Commands (abridged) |
|---|---|---|
| `LlamaPoolManager` | `llama-server` children, ports, slot maps, `SessionAffinity` LRU | `ensure(spec) -> PoolId`, `checkout(pool, conv) -> Slot`, `release`, `eject`, `health`, `status` |
| `ClientPool` | `reqwest::Client` per endpoint (keep-alive, HTTP/2) | `client(endpoint) -> Arc<dyn ChatClient>` |
| `OnnxSidecarManager` | `silk-onnx-serve` children, model refcounts, idle timers | `ensure(model) -> Url`, `release`, `status` |
| `OkfDaemonManager` | `okf serve` children or discovered ones, per canonical db path | `ensure(db) -> OkfClient`, `status` |
| `McpSupervisor` | rmcp sessions per `(node_uid, server_id)` | `open(spec) -> McpSessionRef`, `list_tools`, `call`, `close` |
| `LedgerRegistry` | `macrame::Database` per canonical path | `open(path) -> LedgerHandle` (refcounted) |
| `RunRegistry` | live runs | `start(spec) -> RunHandle`, `get(run_id)`, `by_node(uid)` |
| `DecisionRegistry` | open decisions | `open(req) -> DecisionTicket`, `answer(id, decision)`, `list`, `cancel_run(run_id)` |

### 4.3 From Python threads to tokio

| Python (16-thread-model.md) | Rust |
|---|---|
| The loop is a synchronous generator, driven from any thread | `AgentLoop::run(self) -> impl Stream<Item = StreamEvent>`: an async task on the runtime; consumers `.next().await` or receive on a channel |
| One `asyncio.run` per tool batch | A tool batch is a `JoinSet` on the same runtime; no runtime per batch |
| Sync tools pushed off with `asyncio.to_thread` | Blocking tools (`ripgrep`, file IO via cap-std, conversions) go through `spawn_blocking`; async tools (`HTTP`, `MCP`, `WASM` with async support) are awaited |
| `asyncio.wait_for` timeout per call | `tokio::time::timeout`, plus **real cancellation** of async tools via drop; WASM via epoch interruption; subprocesses via kill-tree (an improvement on Python, where a running call could not be killed, §6.5) |
| `asyncio.gather` + `sequential` flag | Calls go into a `JoinSet` in order; a `sequential` call waits for the calls before it and blocks the ones after it; results are re-ordered to call order (I1) |
| Model streaming generator, stop at next token | `Stream<Item = Result<ModelDelta>>`; `tokio::select!` on the delta stream and the run's stop signal |
| `DecisionSeam`: `threading.Event` + a lock, re-read the committed outcome | `DecisionTicket { rx: watch::Receiver<DecisionState> }`. A waiter awaits a change, then reads the state; cancel sets `Cancelled`, which every waiter reads as deny (D36/D38) |
| `RelaySeam` (a worker asks the parent run's human) | `DecisionScope::child(label)` forwards to the parent's registry entry, labelled with the delegation chain |
| `main_thread_call.py` (D70): a canvas call marshalled to the Qt thread | **Drop.** Graph authoring goes through `weave-control` (§9.6), which is already thread-safe |
| Qt queued signals for events | `tokio::sync::broadcast` per run for UI subscribers, plus an `mpsc` to the node; Weave's `Flight` drains through `LiveFrame` (§17.2) |
| `blocking_seam.py` (the waiter both seams are made of) | `silk_core::wait::Waiter`, a ~60-line wrapper on `watch` with timeout and cancel |
| SQLite optimistic revisions in the task store | macrame supersession + a `rev` field in the plan concept; a conflict returns `Conflict { current_rev }` (I5 unchanged) |

**The tokio runtime.** If Weave already has a multi-thread tokio runtime (it will once
`weave-control` serves SSE), `weave-silk` passes its `Handle`. Otherwise `SilkRuntime`
builds one with `worker_threads = min(8, cores)` and a blocking pool of 64. GPUI's own
executor is never used for Silk work. Results reach the UI only as events (§17.2).

### 4.4 Cancellation, in one place

```text
SilkRuntime.shutdown ─► RunHandle.force_stop ─► RunControl (tree) ─► per-step CancellationToken
                                                    │                    ├─ model stream: select! drops it
                                                    │                    ├─ async tool: JoinSet::abort
                                                    │                    ├─ WASM tool: engine.increment_epoch()
                                                    │                    ├─ subprocess: kill tree (Job Object / pgid)
                                                    │                    └─ blocking tool: runs to its timeout (as Python)
                                                    └─► DecisionRegistry.cancel_run ─► every waiter denies
```

The soft stop stays cooperative (finish the step, take no new one). The force stop now
really cuts running async, WASM and subprocess calls. Python could not do that (G8 notes
"no per-call cancellation"). Each cut call still returns a result (I1), with
`error_type = "cancelled"`.

---

## 5. Wire descriptors

Every value on a Weave wire is a `Serialize + Deserialize + Clone` descriptor in `silk-wire`.
On the wire it is a `Value::Map`. It never holds a socket, a thread, a pool or a closure.
It can be shown in a tooltip, saved, diffed, sent to another process, and checked by the
port's validator. Live resources are looked up in `SilkRuntime` by the ids inside the
descriptor, at the moment a run needs them.

### 5.1 The full table

Python's `nodes/silk_ports.py` registers **19 custom types**. Three more are plain `dict`
wires that Rust gives a real type. The master plan's §5.1 table has 7 rows; this one has all 22.

| Port type | Colour idx | Rust descriptor | Resolved by | Notes |
|---|---:|---|---|---|
| `model_handle` | 232 | `ModelHandle` (§5.2) | `ModelRegistry` | Empty map = unwired (passes the validator, as Python's does) |
| `endpoint` | — | `EndpointSpec { provider, base_url, credential: SecretName, headers, api: OpenAi\|Anthropic\|Gemini\|Ollama }` | `ClientPool` | Config only; nothing is probed until a Model node asks (Python docstring) |
| `silk_toolbox` | — | `ToolBoxSpec { recipe: BuildRecipe, sandbox: SandboxSpec, catalog_rev }` | `ToolCatalog` | The full catalog; a recipe, not a live registry |
| `silk_toolset` | — | `ToolSetSpec { recipe, selection: BTreeSet<ToolId>, grants: Option<FileGrants>, floor: ApprovalFloor, hooks: Vec<HookSpec>, wasm: Vec<WasmToolPin>, mcp: Option<McpBundle>, plan: Option<PlanRef> }` | rebuilt per run | "Derived by recipe rebuild, not view-wrap" is now natural: a spec is always rebuilt |
| `silk_role` | — | `RoleSpec { name, instructions, toolset: ToolSetSpec, gen: GenParams, hooks, max_rounds, output_schema, limits: UsageLimitsSpec, reflection }` | — | `Role.max_rounds` override kept |
| `silk_workers` | — | `WorkersSpec(Vec<WorkerSpec { name, description, role: RoleSpec, model: ModelHandle }>)` | — | Chain of Worker nodes, accumulated in order |
| `agent_message` | 141 | `AgentMessage { id, correlation_id, parent_id, sender, recipient ("*" = broadcast), kind, content, artifacts, ts }` | — | Pure data; Python's `messaging.py` shape, kept for V6 wires (M-S0) |
| `file_permissions` | — | `FileGrants { roots, entries: Vec<(PathBuf, Grant)> }`, `Grant = Blocked\|Read\|ReadWrite` | `silk-sandbox` | Validated at the port (D17); label `<Permissions: N paths>` |
| `dirpath_list` | — | `Vec<PathBuf>` | — | Sandbox roots |
| `toolchains` | — | `Vec<ToolchainSpec>` | `silk-tools::toolchain` | Version-probed when the Toolchain node evaluates |
| `mcp_servers` | — | `McpBundle { servers: Vec<McpSessionRef { node_uid, server_id }>, disabled_tools: BTreeSet<String> }` | `McpSupervisor` | Sessions are node-owned (D19–D21) |
| `silk_plan` | — | `PlanRef { ledger: LedgerRef, plan_id }` | `LedgerRegistry` | Named outright, never "newest by mtime" (D23) |
| `silk_classifier` | — | `ClassifierSpec { chain: Vec<ClassifierBackend>, spec: QuestionSpec, bands: Vec<Band>, thresholds, meter: MeterRef }` | `ModelRegistry` / `OnnxSidecarManager` | Each run takes `for_run` (D-S8) |
| `classifier_model` | — | `DecisionModel { backend: SystemOne, route: Pool(PoolId)\|Url(Url) }` | as above | Answers typed questions; never chats |
| `okf_graph` | — | `OkfHandle { db_path, space, lane: OkfLane }` | `OkfDaemonManager` | Daemon url is *not* stored (it changes per process); looked up by `db_path` |
| `onnx_embedder` | — | `OnnxModelRef { embroider_id, role: Embedding\|Reranker\|Vision\|Decision, device, precision, cache_dir }` | `OnnxSidecarManager` | "Described, never loaded in Weave's process" — kept literally |
| `reranker_model` | — | `RerankerRef { Onnx(OnnxModelRef) \| Gguf(PoolId) \| External { url, family } }` | as above | |
| `image_model` | — | `ImageModelRef { host: Onnx(..)\|External(url), text_partner: OnnxModelRef }` | as above | Shares the text model's space |
| `bobine_settings` | — | `ConverterSettings { ocr, tables, formulas, images, page_range, … }` | `silk-onnx-serve` `/v1/convert` | |
| `events` (was `dict`) | — | `StreamEvent` (§6.6) | — | The one typed event stream; every line has `type, ts, run_id, seq, agent` |
| `gen_params` (was `dict`) | — | `GenParams { temperature, top_p, top_k, min_p, repeat_penalty, max_tokens, seed, stop, grammar, json_schema, reasoning }` | — | From Inference Settings |
| `pool_info` (was `dict`) | — | `PoolStatus { pools: Vec<PoolRow> }` | `LlamaPoolManager::status` | Live; produced via `ctx.display`, not re-evaluation |

### 5.2 `ModelHandle`

```rust
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelHandle {
    pub route: ModelRoute,
    pub alias: String,                       // what the canvas label shows (`<gguf: qwen3-8b>`)
    pub capabilities: Capabilities,          // tools: Native|Fenced|None, vision, json_schema, reasoning
    pub context_len: u32,
    pub pricing: Option<Pricing>,            // D88/D90: cost is a limit and a record
    pub successor: Option<Box<ModelHandle>>, // D89: a handle may name its successor
}
pub enum ModelRoute {
    Pool { pool: PoolId, model_path: PathBuf },  // local llama-server; slot checked out per conversation (D47)
    Endpoint(EndpointSpec),                       // remote; client from ClientPool
    Chain(Vec<ModelHandle>),                      // Model Fallback node (D87: transient → retry, terminal → next)
}
```

The label formatter is kept: `<backend: name>`, because a local pool and a paid endpoint
have different failure modes and a different bill (Python's docstring, kept in the Rust doc
comment).

### 5.3 Validators

Each port type registers a validator in `silk-nodes` (`fn validate(&Value) -> Result<(), PortError>`).
Weave calls it at connect and evaluate time. The Python rules carry over word for word:
*absence passes* (an empty map or an unwired input), and only a *populated* value is held to
its shape. A failure message names the fix, e.g. `model_handle needs "route"; wire a GGUF
Loader or a Model node`.

---

## 6. `silk-core`

Target ~9–11k lines. Python sources: `agent_loop`, `protocols`, `graph_engine`, `compaction`,
`prefix_guard`, `prefix_stats`, `usage_limits`, `usage`, `reflection`, `output_schema`,
`run_control`, `run_context`, `decision_seam`, `decision_registry`, `decision_log`,
`blocking_seam`, `approval`, `approval_floor`, `signoff`, `hooks`, `hook_catalog`,
`tool_box`, `toolset`, `toolset_build`, `tool_groups`, `role`, `capabilities`, `presets`,
`stream_events`, `event_format`, `tool_calling`, `tool_transport`, `model_errors`,
`messaging`, `subagent`, `orchestrator`, `triage`, `tool_search`, `tool_discovery`,
`spill` (interface only).

### 6.1 The two protocols become two traits

```rust
#[async_trait]
pub trait AgentEngine: Send {
    /// One model request. Owns the history. Never executes tools, never loops.
    fn stream_response(&mut self, gen: &GenParams, cancel: CancellationToken)
        -> BoxStream<'_, Result<ModelDelta, ModelError>>;
    fn append(&mut self, msg: Message);
    fn history(&self) -> &[Message];
    fn replace_history_prefix(&mut self, upto: usize, summary: Message); // compaction (I9)
    async fn count_prompt_tokens(&self) -> Result<u32, ModelError>;     // /tokenize or estimator
    fn last_stats(&self) -> &RequestStats;
    fn sibling(&self) -> Box<dyn AgentEngine>;                           // compactor's own engine
    fn observe(&mut self, obs: Arc<dyn HistoryObserver>);                // T11 transcript hook
}

#[async_trait]
pub trait ToolRegistry: Send + Sync {
    fn schemas(&self, role: &RoleGate) -> Vec<ToolSchema>;               // I4 half 1: invisible
    async fn execute_batch(&self, calls: Vec<ToolCall>, ctx: &BatchCtx)
        -> Vec<ToolResult>;                                              // I1: one per call, same order
}
```

`GraphEngine` is the production engine. `ToolBox` is the production registry. Both are
behind the traits so `FakeEngine` (scripted deltas) and `FakeTools` drive every core test.
That is how Python's `tests/` work today, with `OpenAIClientMock` demoted to a test double (G11).

### 6.2 `AgentLoop`

```rust
pub struct AgentLoop {
    engine: Box<dyn AgentEngine>,
    tools: Arc<dyn ToolRegistry>,
    role: RoleSpec,
    hooks: HookChain,
    limits: Arc<UsageLimits>,      // shared across a fan-out when the budget is global (T3)
    control: RunControl,
    decisions: DecisionScope,
    compactor: Option<Compactor>,
    validator: Option<OutputValidator>,
    reflection: ReflectionConfig,
    max_rounds: u32,               // 16, or Role.max_rounds
    ids: RunIds,                   // run_id, agent id, seq counter
}
impl AgentLoop {
    pub fn run(self, input: RunInput) -> impl Stream<Item = StreamEvent> + Send;
}
```

The round, written as the Python loop does it:

1. **Before the run:** `before_run` hooks, then emit `run.start` (with the system prompt,
   which closes G10), then snapshot the policy (D38).
2. **Each round, up to `max_rounds`:**
   1. Take steering (`control.take_steering()`). If there is any, emit `run.steered` and
      append it as one user turn.
   2. Check pressure: `compactor.should_compact(tokens, context_len)`. If so, compact
      (§6.3, at most once per run).
   3. `before_model_request` hooks, emit `model.request`, stream deltas (`model.delta`),
      `after_model_response`, emit `model.response`.
      - On a stream error, classify it (`model_errors`). An `overflow` with a compactor and
        no compaction yet means compact, then retry once (D40). A transient error asks
        again (D87). A terminal error emits `EventError{context: stream_response}`, and the
        run ends.
   4. Parse tool calls (native, or fenced via `tool_calling.rs`).
      - **No calls:** if steering is waiting, the answer is not the last word, so go to (1).
        Otherwise validate the output (`output_schema`, retry up to `max_output_retries`),
        then finish.
      - **Calls:** `execute_batch` (§6.5), emit `tool.call`/`tool.result`/`tool.denied`,
        apply reflection (at most one nudge per round, never after a final denial), check
        usage limits.
   5. Interrupt check: `control.interrupt_pending()` cuts at the next token (§4.4).
3. **After the run** (in a `Drop`-safe guard, so it holds on every exit path: I2):
   `after_run` hooks exactly once, then `run.finished` with a **`RunOutcome`**.

**`RunOutcome` closes G13 by construction.** Python inferred the outcome from which events
arrived, and a `max_rounds` exhaustion looked like a normal finish. Rust emits it explicitly:

```rust
pub enum RunOutcome {
    Final { text: String },
    Stopped { soft: bool, text_so_far: String },        // stop is no longer "indistinguishable" (05-lifecycle)
    RoundsExhausted { text_so_far: String, rounds: u32 },
    UsageLimit { limit: LimitKind },
    OutputInvalid { attempts: u32, last_error: String },
    ModelError { kind: ModelErrorKind, message: String },
    SignoffParked { plan: PlanRef },                    // the agent ended its own run for sign-off
}
```

`EventRunResult` keeps its shape for V6 event consumers and gains `outcome`. The Agent node
shows `RoundsExhausted` as a warning with a **Continue** action (one more round budget). That
is the "more autonomy is a config change" the docs describe.

### 6.3 Compaction (D24/D25/D40/D41, I9)

Port `compaction.py` (897 lines) without changes in policy:

- The trigger is pressure (a fraction of `context_len`, default from Python) or a classified
  overflow. It runs at most once per run.
- It cuts only on **whole-round boundaries** (I9): never between a tool call and its result.
- The summary is produced by `engine.sibling()` with the compactor's own prompt; previous
  summaries are carried forward.
- `replace_history_prefix(upto, summary)` swaps the prefix. The transcript observer records
  a `compaction` entry with `REPLACES` edges (T11 §5.4). `.silk/spill` archiving is kept only
  when the transcript ledger is off.
- `after_compaction` hook, `EventCompaction { tokens_before, tokens_after, reason, first_kept }`.
- **I11 / prefix guard** (`prefix_guard.py`): the system prompt plus the tool schemas form a
  stable prefix. A hash is taken at run start and checked before every request. A change
  mid-run (a tool hot-loaded) is a logged `prefix.changed` event, never silent, because it
  costs the KV cache (G15, D41/D44). `prefix_stats.rs` keeps the hit and miss counters that
  `llama-server` reports (`cache_n`, `prompt_n`).

### 6.4 `RunControl`

A straight port of `run_control.py`, using `std::sync::Mutex` (never held across an await)
plus `tokio::sync::Notify`:

```rust
pub struct RunControl { inner: Arc<Mutex<ControlState>>, notify: Arc<Notify>, parent: Option<Weak<..>> }
pub enum Mode { Queue, Steer, Interrupt }
impl RunControl {
    pub fn post(&self, text: String, mode: Mode) -> ItemId;
    pub fn remove(&self, id: ItemId) -> bool;
    pub fn set_mode(&self, id: ItemId, mode: Mode) -> bool;
    pub fn pending(&self) -> Vec<PendingItem>;
    pub fn request_stop(&self, force: bool);        // soft = finish step; force = cut + end
    pub fn stop_level(&self) -> StopLevel;
    pub fn child(&self, label: &str) -> RunControl; // orchestrator delegation: one per worker
    pub fn children(&self) -> Vec<RunControl>;
    pub fn take_steering(&self) -> Vec<PendingItem>;  // loop side
    pub fn take_queued(&self) -> Vec<PendingItem>;    // node side, after the run
    pub fn subscribe(&self) -> watch::Receiver<u64>;  // UI: RunQueueView repaints on change
}
```

The chat-pulse protocol is kept for V6 graphs: a pulse on Prompt `chat` → Agent `run` is
either a message (`text` or `{text, mode}`) or an action (`{"action":"stop","force":bool}`,
`{"action":"clear"}`). The new `silk.run_action` control method (§17.1) calls the same
functions directly.

#### 6.4.1 Cancelling a run on purpose

An upstream edit never cancels a run (§15.3). A run ends early only when someone or
something asks for it. Every way to ask ends in the same two calls,
`RunControl::request_stop(force)` and, for a whole graph, `RunRegistry::stop_all(force)`.
So the behaviour is identical whichever way is used: a soft stop finishes the step in
progress and takes no new one; a force stop cuts it (§4.4). A stop on an orchestrator
reaches all its workers.

| Where | What | Soft / force | Exists in Python? |
|---|---|---|---|
| Agent / Orchestrator node body | **StopEscalation** button: 1st press soft, 2nd press force | both | yes (stop button) |
| RunQueueView worker tree | stop one worker without stopping the rest | both | yes |
| Prompt node | **Stop** button and the `{"action":"stop","force":…}` chat pulse | both | yes |
| Node context menu | **Stop run** / **Force stop run** (shown while the node is running) | both | no — new |
| Window menu + shortcut | **Stop all agents** (`Ctrl+Shift+.`), and force with `Ctrl+Alt+Shift+.`; also in the DecisionInbox dock header | both | no — new |
| `silk.run_action` | `soft_stop` / `force_stop` for one node; `silk.stop_all {force}` for every run (new method) | both | n/a (control API) |
| ACP | `session/cancel` | force | n/a |
| `silk-cli run` | Ctrl+C once = soft, twice = force | both | n/a |
| Disable or delete the node | `Kernel::cancel_detached` → force | force | yes (on delete) |
| Close the window / quit | `SilkRuntime::shutdown` → force all | force | yes |
| *Stop and re-run* (after *inputs changed*) | force stop, then start with the new inputs | force | no — new |
| Limits | usage limits, cost limit, `max_rounds`: the run ends itself with its `RunOutcome` | — | yes |

What a cancelled run leaves behind: the outcome is `Stopped { soft, text_so_far }` and the
node shows it as stopped, not as a normal finish. Every cut tool call returns a `cancelled`
result (I1). Open decisions are denied (D36). `after_run` fires once (I2). The transcript
keeps everything up to the stop, with the cut assistant turn marked `partial`. Queued
prompts stay in the queue and are not started; the node offers *Run queued*.

### 6.5 Tool batches (I1, I3, I4)

`ToolBox::execute_batch`, one call at a time, in this order:

1. **Unknown name** → result `error_type: unknown_tool` with the roster ("errors carry the fix").
2. **Role gate** (`role_permits`) → `role_denied` + a suggestion, `tool_denied` hook; reflection
   is told the denial is final (I4 half 2).
3. **Validation** (`wrap_tool_validate` around a JSON Schema check, generated by `schemars`)
   → `validation_error` + `correct_schema`, `on_tool_validate_error`.
4. **Approval floor** (`ApprovalFloor` + `GrantStore`): `ReadOnly` passes; `Mutating` /
   `External` / `Process` ask through `DecisionScope` unless a grant covers the call.
   An unanswered or cancelled ask denies (D36).
5. **Stop check** (`bind_stop`): after a stop, every call not yet started comes back
   `cancelled` (G8).
6. **Execute** (`wrap_tool_execute` → `before_tool_execute` → tool → `after_tool_execute`),
   with a timeout, in the `JoinSet` honouring `sequential`.
7. **Spill**: a result over the budget is stored by `SpillStore`, and the model sees a
   preview plus a `spill:` handle that `view_file` can page (keeps the context small).

Every branch builds a `ToolResult { call_id, name, ok, content, error_type, meta }`. Nothing
returns `Err` across the loop boundary (I1). A property test feeds random batches of
unknown, denied, invalid, slow, panicking and cancelled calls, and checks one result per
call, in call order, every time (§19).

### 6.6 `StreamEvent`

One `#[serde(tag = "type")]` enum in `silk-wire`, with type strings identical to Python's
(`stream_events.py`), so a V6 Hook Monitor log and a Rust one read the same:

`run.start`, `model.request`, `model.delta`, `model.response`, `model.switch`,
`tool.call`, `tool.result`, `tool.denied`, `run.steered`, `plan.summary`,
`decision.request`, `decision.response`, `chat.turn`, `worker.event`, `context.cleared`,
`run.result`, `run.finished`, plus the event types Python keeps outside the dotted
vocabulary (`error`, `usage_limit`, `reflection`, `compaction`, `final_result`). Rust adds
`prefix.changed` and `cost.update` (D90).

The envelope is Python's, flat: `{type, ts, <event fields>, run_id, seq, agent, agent_id,
worker?}`, with the envelope applied last so an event cannot overwrite its run's identity.
*(M-S0: this replaces the nested `agent: {uid, name, depth}` first planned, so V6 logs parse
unchanged; a depth field can be added later as an optional key.)* `seq` is per run and
gap-free, so a consumer can detect a drop. Unknown types pass through (a monitor that does
not know a type still logs it).

**Two sinks, never mixed (§5.5.2):**

- `EventSink` (T7/D85) writes redacted JSONL to `~/.weave/silk/runs/<run_id>.jsonl`:
  counts, durations, names, statuses, lengths and key names, never content. That rule is
  enforced by type: the sink takes a `RedactedEvent`, built only by `StreamEvent::redact()`.
- `TranscriptLedger` (§7.4) holds full content, on by default when a sandbox root is wired
  (with an opt-out toggle on the Agent node; unwired/scratch nodes stay pure in-memory,
  and `.silk/` is created lazily on first write), with retention and purge.

### 6.7 Hooks (16 names, catalog, bindings)

Hook names are kept exactly (Appendix D). `HookChain` holds typed `Hook` trait objects:

```rust
pub trait Hook: Send + Sync {
    fn id(&self) -> &str;
    fn events(&self) -> &[HookEvent];
    fn on(&self, ev: &mut HookCtx<'_>) -> HookFlow;        // Continue | Replace(..) | Deny(reason)
}
```

- `hook_catalog.py` (1178 lines) is the user-facing list of ready-made hooks, each with a
  config schema. It becomes `HookCatalog` with `schemars` schemas. The ToolBox and Role
  nodes' hook popovers render from those schemas (§16).
- `ToolboxBound` hooks (`classifier_hooks.py`) take a `ClassifierSpec` per run (§10.6).
- G22 stays closed: a configured binding never silences the hook's run-level half. That
  needs a regression test.
- **No Python hooks.** A user hook is a `weave:fn@1.0` WASM component exporting a
  `hook-<event>` function (Tier 2). The same sandbox rules apply. This replaces "third-party
  Python extension packs", which were declined anyway.

### 6.8 Capabilities, ToolSets, Roles, Presets

- `capabilities.rs`: a *capability* packages tools + instructions + hooks + ordering
  (design rule). Built-in capabilities: `Files`, `Planning`, `Toolchains(<preset>)`, `Web`,
  `Documents`, `Okf`, `GraphAuthoring`, `NodeDev`, `Suites`, `Delegation`, `Recall`,
  `Classify`, `ToolSearch`.
- `toolset_build.rs`: `BuildRecipe` is a list of capability attachments with their configs.
  A ToolSet is built by **re-running** the recipe, then restricting it to the selection,
  then re-rooting the sandbox from `FileGrants`. Each agent gets an independent `ToolBox`.
- `tool_groups.rs`: groups for the ToolTree (Files / Code / Web / Plan / Graph / …).
- `role.rs`: `RoleSpec` → `RoleGate` (allow-list + floors) + the system prompt assembly
  (`09-system-prompt-assembly`: the role instructions, then capability instructions in
  order, then the tool roster when schemas are fenced, then the plan summary).
- `presets.rs`: named configurations shipped in `silk-nodes/presets/*.json`
  (`PresetBar`), forward-compatible JSON.

### 6.9 Usage limits, reflection, output validation, cost

- `UsageLimits`: requests, input tokens, output tokens, tool calls, **cost** (D88: "cost is
  a limit, not a hook"). It is `Arc`-shared across a fan-out when the budget is global.
  `EventUsageLimit { limit_type }` names the cap that fired (G7).
- `CostLedger` (D90: "cost is also a record, and it writes itself"): a `cost:<run>` concept in
  `history.macrame` per request, from `Pricing` × usage (§7.5).
- `Reflection`: nudges after validation errors and tool errors, at most one per round, never
  after a final denial.
- `OutputValidator`: a JSON Schema (`output_schema.py`) with `max_output_retries`. On a
  failure, `OutputInvalid`.

### 6.10 Decisions (D30, D35–D38, D48, D49, D51, D59, D77, D82)

```rust
pub struct DecisionRequest {
    pub id: DecisionId, pub run_id: RunId, pub agent: AgentRef, pub chain: Vec<String>, // relay label
    pub tool: String, pub args_preview: String /* redacted per floor */, pub floor: FloorClass,
    pub reason: String, pub options: Vec<DecisionOption>, pub deadline: Option<Instant>,
}
pub enum Decision { Deny { reason: Option<String> }, AllowOnce, AllowRun, AllowAlways { scope: GrantScope } }
```

- **D48 / I12**: the answerer is the Agent node's own UI (the `DecisionStrip`), and the
  `DecisionInboxDock` mirrors every open decision (D59). There is never a node for it,
  because a node exists only at a turn boundary (I12).
- **D36/D38**: no answerer, a timeout, a stop or a failure all mean *deny*. The policy is
  snapshotted at run start.
- **AllowAlways** writes a grant (`grants.json`, D35), pinned where relevant to the bytes:
  the SHA-256 of a WASM tool or a node build (§22 q10/q11). The `GrantManagerDock` revokes it.
- **Sign-off** (`signoff.rs`, D-sign-off): deviations (rescope, goal revision, final
  completion under a human policy) are *held* and applied only on sign-off. The agent parks
  by ending its run with `SignoffParked`.
- `decision_log.rs`: every request and answer goes into `history.macrame` (content-free:
  ids, tool name, outcome, latency).

### 6.11 Multi-agent (`orchestrator`, `subagent`, `messaging`, `task_board`)

- `delegate`, `delegate_parallel` and `list_workers` are mounted by `attach_orchestrator_tools`.
  `max_depth` defaults to 2 (`DELEGATION_MAX_DEPTH`, T5), with a cycle guard.
- A worker is an `AgentLoop` with `RunControl::child(label)` and `DecisionScope::child(label)`
  (`RelaySeam`). It runs as a task on the same runtime. `delegate_parallel` is a `JoinSet`.
  G18 (unsound with more than one assignment) stays closed: each assignment gets its own
  `ToolBox` rebuilt from the worker's recipe, and file writes go through the per-path locks.
- G19: toolchain subprocess writes are serialized with the file locks (the sandbox takes the
  locks for the toolchain's declared output paths).
- `task_board.rs` (D58): the projection of a plan across agents, read by the Plan Viewer.
- `worker.event` re-emits a worker's events into the parent's stream with `agent.depth + 1`.

### 6.12 Tool search and discovery (D4–D6)

`search_tools` is the model-facing tool for large catalogs. Ranking is BM25 over name,
description and tags (G2 closed in Python by implementing real BM25), optionally reranked by
the wired reranker. The index is derived and rebuildable (design rule), kept in memory and
rebuilt when the catalog revision changes. `tool_discovery.rs` handles the "load more tools"
flow: discovered tools join the *next* round's schemas, and the prefix guard logs it.

---

## 7. `silk-ledger`

Target ~5–6k lines. Python sources: `ledger.py` (1474), `task_store.py` (1214),
`plan_discovery.py`, `plan_render.py`, `task_board.py` (data half), `remember.py`,
`cost_ledger.py`, `event_sink.py`, `spill.py`, `decision_log.py` (store half), plus the T11 design.

### 7.1 `LedgerRegistry` (D62)

```rust
pub struct LedgerRegistry { open: Mutex<HashMap<PathBuf /*canonical*/, Weak<LedgerInner>>> }
#[derive(Clone)] pub struct LedgerHandle(Arc<LedgerInner>);   // wraps macrame::Database
impl LedgerRegistry { pub async fn open(&self, path: &Path, kind: LedgerKind) -> Result<LedgerHandle>; }
```

- There is **one `macrame::Database` per canonical path per process**. `dunce::canonicalize`
  is used on Windows, so `D:\x` and `d:/x/` are the same file.
- macrame's own single-writer actor serializes writes. Readers use `read_conn()`. The
  Python hang with eight threads writing one task ledger
  (`test_only_one_agent_wins_a_contested_claim`, T11 open question 1) was a
  binding-level contention problem. In Rust all eight writers share one handle, so the
  Phase 3 gate's **8-thread stress test** is the proof.
- Files per sandbox root: `.silk/tasks.macrame` (plans), `.silk/history.macrame` (memory,
  decisions, costs), `.silk/transcript.macrame` (T11). Plan discovery skips `history` and
  `transcript` by stem (`HISTORY_STEM`, plus the new `TRANSCRIPT_STEM`).
- `LedgerKind` writes a `kv` schema marker (`silk.ledger.kind`, `silk.ledger.schema`), so
  opening a history file as a task ledger fails with a fix-carrying error.

### 7.2 `TaskLedger` (D63–D66)

The Python concept and edge model is kept exactly, so files written by Python Silk open in
Rust Silk without a migration (a fixture test proves it).

- Concepts: `plan:<id>`, `task:<plan>:<n>`, `goal:<plan>`, `deviation:<plan>:<n>`.
- Edges: `INPLAN`, `DEPENDS`, `CLAIMEDBY`, `SUPERSEDES`.
- Writes go through `WriteBatch` (atomic, D65). A claim is a compare-and-set on the task's
  `rev`; the loser gets `Conflict { current_rev, holder }` (I5).
- Reads never mutate. `plan_changed_event` re-streams `plan.summary` only when `rev`
  advanced (I5).
- Ops map to tools: `plan_start`, `task_add`, `task_update`, `task_complete`,
  `task_rescope` (held for sign-off), `goal_revise` (held), `task_claim`, `plan_view`,
  `plan_history` (bitemporal: `as_of` a time).
- `plan_render.rs` renders Markdown via `mordant` for the Plan Viewer and the `plan.summary` event.

### 7.3 `HistoryLedger`, `remember`, `recall` (§17, D60, D66)

- `remember` writes the run's outcome summary, files touched (`TOUCHED` → `file:<path>`)
  and tags at run end. `recall` is a tool: a query over `history.macrame`, with macrame
  vector search when an embedder is wired (`EmbedderRef`), else keyword search.
- Run identity (D60) joins `history.macrame`, the events port and the transcript:
  `run:<run_id>`.

### 7.4 `TranscriptLedger` (T11, `SessionStore` in the master plan)

This is built new in Rust, from the T11 design, with R6 applied:

| T11 concept | Rust storage |
|---|---|
| `conv:<uuid>` | concept, payload `{title, created_at, agent_uid, parent_conv, fork_point}` |
| `head:<conv>` | concept, **superseded** on append, rewind and fork (its history is the navigation log) |
| `msg:<conv>:<seq>` | concept; `content` inline under 4 KiB, else `blob:<sha256>` via `blob_put`; tool results are **always** blobbed (answers T11 Q2) |
| `req:<conv>:<seq>` | concept; leaf, system-prompt hash, model id, gen params, tokens |
| `cmp:<conv>:<seq>` | concept + `REPLACES` edges to the messages it stands for |
| `bsum:<conv>:<seq>` | concept (branch summary on rewind) |
| `PARENT`, `INCONV`, `SENT`, `INRUN`, `TOUCHED` | edges, as T11 |

**Operations:**

- `append(msg)`: one `WriteBatch` holding the concept, its edges and the superseded head
  (T11 says "concept, then batch of edges": Rust can make it one atomic batch, so the
  orphan case goes away).
- `build_context(conv, as_of: Option<Instant>) -> Vec<Message>`: walk `PARENT` from the
  head, reverse, apply the newest compaction. The property test is the T11 phase 1 test:
  after every mutation, `build_context == engine.history()`, across native and fenced tool
  calls and compactions.
- `rewind(conv, to: MsgId, summary: Option<String>)`: supersede the head. Rewinding to a
  user message returns its text for the prompt box.
- `fork_in_place(conv, at: MsgId) -> ConvId`: a new conversation whose first `PARENT`
  crosses into the source (or a `macrame::fork_after`, if the measurement in Phase 3 shows
  it is cheaper for long trees).
- `export_detached(conv, path)`: copy the active path into a new file. Explicit only.
- `redact(msg)` / `purge(conv)`: blobs are deleted; inline content is retired (bitemporal:
  the old version is no longer current, and the file keeps it until `purge` rewrites).
  The UI wording says exactly what is and is not removed (T11 §7).

**Decisions on T11's open questions:**

1. Threading: one handle per file (§7.1). Writers on worker tasks share it.
2. Small secrets: tool results are always blobbed; user and assistant text under 4 KiB is
   inline, and the purge dialog says so.
3. Streaming: a stopped turn is recorded with what arrived (`partial: true`).
4. One file or two: **two** (`transcript.macrame` beside `history.macrame`). Purge and size
   stay independent.
5. Multi-agent: a worker gets its own conversation with `PARENT` → the orchestrator's
   message that spawned it (`spawned_by`). This makes continuable subagents (M-S10) a resume
   of that conversation.

`HistoryObserver` is the engine hook (`AgentEngine::observe`). Three engine call sites
report mutations: append, replace prefix, clear. The Agent node's saved
`silk_agent.history` stays as the fallback when the ledger is off.

### 7.5 `CostLedger`, `EventSink`, `SpillStore`

- `CostLedger` (D90): `cost:<run>:<seq>` concepts with `{model, input, output, cached,
  price, currency}`. The Agent node's badge and `silk-cli ledger cost --since 7d` read it.
- `EventSink` (T7/D85): redacted JSONL. Rotation: keep 30 days or 500 MiB, whichever comes
  first (new; Python never rotated).
- `SpillStore` (`spill.py`): large tool output goes to `.silk/spill/<run>/<call>.txt`
  (or a transcript blob when the ledger is on), and the model gets a handle and a preview.

### 7.6 No `SqliteTaskStore`

Not ported (R5). Old `.silk/tasks.db` files are converted once with `silk-cli migrate tasks`.
The task node shows a *Convert old task database* action when it finds one next to an
empty ledger.

---

## 8. `silk-sandbox`

Target ~2.5–3k lines. Python sources: `file_grants.py`, `tools/file_sandbox.py`,
`tools/file_locks.py`, `approval_floor.py`, `load_floor.py`, `suite_pins.py`, `grants.py`,
`import_reach.py`, `mcp_reach.py` (policy half), `credentials.py`.

### 8.1 `FileGrants` (D16–D18)

- **Nearest-ancestor wins**: `/repo` = ReadWrite, `/repo/secrets` = Blocked,
  `/repo/secrets/public` = Read.
- Paths are canonicalized **on disk** before the check (symlinks and junctions resolved).
  For a path that does not exist yet (a write), the deepest existing ancestor is
  canonicalized, then the remainder is appended after rejecting `..` and `.` components.
- Windows rules (new, explicit): reject `\\?\` and device paths (`\\.\`, `CON`, `NUL`, …),
  alternate data streams (`file.txt:stream`), and 8.3 short names (by canonicalizing).
  Comparison is case-insensitive on Windows.
- The check-then-open gap is closed **after** the open, in `silk-sandbox::handle`: a file
  tool opens the path the grant check approved, then asks the *handle* where it really landed
  (`GetFinalPathNameByHandleW` on Windows, `/proc/self/fd/<n>` on Linux) and refuses a file
  with more than one hard link. There is no `cap-std` `Dir` here and no `dirfd` — Windows has
  no `dirfd` — so the opened handle itself is the capability.

### 8.2 Locks

`PathLocks`: one `tokio::sync::RwLock` per canonical path, created on demand and dropped
when unused (a `Weak` map). Writes take the write lock; reads take the read lock. Toolchain
subprocesses take write locks on their declared outputs for their whole run (G19).

### 8.3 Process scrubbing

Child processes (toolchains, MCP stdio servers, sidecars) start with an **allow-listed**
environment (`PATH`, `SYSTEMROOT`, `TEMP`, `HOME`/`USERPROFILE`, locale) plus what the spec
declares. Variables that match `*KEY*`, `*TOKEN*`, `*SECRET*`, `*PASSWORD*` are never passed,
unless a spec names them via `SecretName` (D22). Output is bounded (spills past 1 MiB). On
Windows the child joins a Job Object with `KILL_ON_JOB_CLOSE`; on Unix it gets its own
process group plus `PR_SET_PDEATHSIG` on Linux.

### 8.4 `ApprovalFloor` and `LoadFloor` (D77)

- `FloorClass`: `ReadOnly`, `Mutating`, `External` (network or other processes),
  `Process` (runs code), `Authoring` (changes the graph), `Load` (loads code into the host).
- Every tool declares its floor. An MCP tool's floor comes from `mcp_reach` (its annotations,
  then a conservative default of `External`).
- **`LoadFloor`** is "the floor nobody may lower" (D77): loading agent-built code always asks,
  and no grant or preset can turn that off. It is enforced in `silk-tools` at the single place
  where a load happens (`node_dev_load`, `load_suite`, the WASM `ToolLoader`).

### 8.5 `SuitePins` (D3)

SHA-256 of every agent-built artifact (WASM tool, WASM node, suite manifest), recorded on
approval. A load verifies the bytes against the pin. A changed byte means a new approval
("approve once, pinned to the bytes", §22 q10/q11).

### 8.6 G21

"Write authority over an importable directory is process authority" (G21, REPORTED). In
Rust this mostly goes away: nothing imports `.py` from a granted directory. It remains for
two cases, which get a **Process**-class floor: (a) a granted directory on Weave's plugin
search path, (b) a toolchain that runs code from a granted directory (`cargo test`,
`run_python`). `import_reach.rs` computes (a) from Weave's plugin roots, obtained via
`WeaveControlClient`.

---

## 9. `silk-tools`

Target ~9–11k lines. Python sources: `functions/tools/*` (6.6k), `tool_box.py` (registry
half), `node_dev.py`, `self_modify.py`, `graph_author.py`, `control_seam.py`,
`weave_contract.py`, `bobine_convert.py` (client half), `okf_knowledge.py`, `classify_tool.py`.

### 9.1 The `Tool` trait

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn decl(&self) -> &ToolDecl;            // name, description, schema (schemars), floor, sequential, timeout, group, tags
    async fn call(&self, args: serde_json::Value, cx: ToolCx<'_>) -> ToolOutput;
}
pub struct ToolCx<'a> { sandbox: &'a Sandbox, run: &'a RunIds, cancel: CancellationToken,
                        spill: &'a SpillStore, ledgers: &'a LedgerRegistry, weave: Option<&'a WeaveControlClient>, … }
```

Tools are declared with a derive so the schema can never drift from the parser:

```rust
#[derive(Deserialize, JsonSchema)]
/// Replace an exact string in a file. Fails if `old` occurs zero or more than one time.
struct EditFile { path: String, old: String, new: String, #[serde(default)] replace_all: bool }
#[silk_tool(name = "edit_file", floor = Mutating, group = "files", sequential_per = "path")]
async fn edit_file(a: EditFile, cx: ToolCx<'_>) -> ToolOutput { … }
```

`sequential_per = "path"` is new: two edits to different files run in parallel, two to the
same file run in order. Python had only whole-tool `sequential`.

### 9.2 Tier 1 tools (69 native, plus 15 toolchain names from presets)

The full list with Python sources is in Appendix C. Implementation notes per group:

| Group | Rust approach |
|---|---|
| Files (17) | cap-std `Dir`; `similar` for unified diffs (`diff_files`, and every edit's result carries its diff); `ignore` for `.gitignore`-aware walks (`directory_tree`, `find_files`); binary detection by `content_inspector`; line-numbered `view_file` with pagination and spill handles |
| Search (2) | `ripgrep_search` via `grep-searcher` + `grep-regex` in-process (no `rg` binary); `search_files` = glob + content filter |
| Plan / tasks (9) | `silk-ledger` TaskLedger (§7.2) |
| Context (2) | `compact_context` (asks the loop for a compaction at the next boundary), `recall` |
| Web (6) | MCP to `gossamer-mcp` first, in-process later (R7) |
| Documents (1) | `convert_document` → `silk-onnx-serve` `POST /v1/convert` (bobine) |
| OKF (6) | `okf_search`, `okf_read`, `okf_traverse`, `okf_update`, `okf_supersede`, `okf_delete` → `OkfClient` (§12); write ops have floor `Mutating` |
| Graph authoring (10) | `WeaveControlClient` (§9.6); floors as Python (read = low, write = medium/high) |
| Node dev (10) | `weave-dev` driver (§9.7) |
| Suites (4) | `WeaveControlClient` `plugins.*`; `request_relaunch` is a *request*, never an action (D79) |
| Delegation (3) | `silk-core` orchestrator |
| Meta (2) | `search_tools`, `classify` |

### 9.3 Tier 2: the WASM `ToolLoader` (`silk:tool@1.0` = `weave:fn@1.0`)

- Sources: `<project>/.silk/tools/*.wasm`, components written by node-dev, and pinned
  components from the catalog.
- A load requires **LoadFloor approval + SuitePins verification** (§8.4–8.5).
- Each call gets a **fresh `Store`**, with a `WasiCtx` built from the calling agent's
  `FileGrants`. Read roots are preopened with `DirPerms::READ | FilePerms::READ`, ReadWrite
  roots add `MUTATE`, and Blocked subpaths are hidden by a filtering `WasiView` that refuses
  any open under them. The environment is empty, there is no network (unless a future
  `weave:fn@1.1` adds a granted `wasi:http`), memory is capped at 64 MiB, and the timeout
  uses epoch interruption (an engine-wide ticker, 10 ms).
- `list-functions` becomes `ToolDecl`s. The floor is `ReadOnly` if `side-effects = false`
  and no ReadWrite root is preopened, else `Mutating`.
- **Same wasmtime as Weave** (pin invariant), so `WasmFunctionNode` and the ToolLoader share
  one `Engine` config. A component is usable both as a node on the canvas and as a tool.
- **Weave can reuse this.** `weave-silk` passes Weave's `wasmtime::Engine` so compiled
  modules are cached once.

### 9.4 Toolchains

```rust
pub struct ToolchainSpec { name: String, kind: ToolchainKind /* Cargo|Python|Node|Custom */,
                           exe: PathBuf, env: BTreeMap<String, EnvValue>, cwd_policy, version: Option<String> }
pub struct ToolchainCommand { tool_name: &'static str, args_template: &'static [&'static str],
                              parses: OutputParser /* cargo json, ruff json, plain */, floor: FloorClass, writes: WritePolicy }
```

The 15 V6 tool names come back as presets. The `Toolchain` node version-probes each enabled
entry on evaluate, so a broken path fails on the node, not inside a run.

### 9.5 Tier 3: MCP tools

These come from `silk-mcp` (§13), named `<server_id>__<tool>`. They are never re-wrapped,
and Silk's own tools are never exposed as loopback MCP (§5.3 rule).

### 9.6 `WeaveControlClient` (replacing `weave_contract.py`'s 24 hooks)

A JSON-RPC client over the same protocol `weave-control` serves (`native.rs`): in-memory
channel when embedded in `weave-gpui`, stdio or TCP otherwise. **Silk does not depend on
`weave-control`.** The client is ~400 lines of request types in `silk-tools/src/weave/`,
following the published protocol doc, with a contract test in Weave (§19.4).

| Python reach-in (from `weave_contract.py`, grouped) | Control method |
|---|---|
| Node registry listing, class lookup, declaration read | `catalog.list`, `catalog.describe` |
| Place a node, connect, disconnect, remove | `graph.apply` (`add_node`, `connect`, `disconnect`, `remove_node`) |
| Read node settings, set a value | `node.params`, `param.set` (coalesced, one undo step per agent action) |
| Evaluate, read an output | `graph.evaluate`, `node.outputs` |
| Canvas title rendering check (G9) | `graph.get` (the node is in the model, so it renders) |
| Plugin roots, suite list, load, reload | `plugins.list`, `plugins.load`, `plugins.reload` |
| Request a relaunch | `app.request_relaunch` (**new**, §17.3) |
| Main-window dock manager (for docks) | — (Rust docks register via `weave-gpui-ext`) |
| Panel mirror (Decision Inbox, D59) | — (`DockExtension`) |
| Node colour, title, selection for "show me" | `graph.apply` `set_color`/`set_title`, `view.select` (**new**) |
| Undo grouping for an agent's batch of edits | `graph.apply` with a `label` (already one step) |
| Whitelist of placeable nodes (`node_whitelist`, D71) | Silk-side filter over `catalog.list` |
| Live status of a node (busy/error) | `node.state` (**new** if not present) |

Every graph-authoring call carries `origin: "silk:<run_id>"`, so Weave's undo history shows
"Agent: place node" and a person can undo agent edits like their own.

### 9.7 Node development (D69–D80, `node_dev.py` 1216, `self_modify.py` 610)

The ten `node_dev_*` tools drive **`weave-dev`** (the CLI from Phase 2a/c, with C, C++,
TypeScript and Python sets and `serve`):

| Tool | `weave-dev` call | Floor |
|---|---|---|
| `node_dev_declare` | write `weave-node.toml` / declaration JSON in the workspace | Mutating (low) |
| `node_dev_reference` | `weave-dev reference <lang>` (docs + examples) | ReadOnly |
| `node_dev_scaffold` | `weave-dev new --lang rust\|ts\|c\|cpp --target wasm` | Mutating |
| `node_dev_write_kernel` | file write inside the workspace (sandboxed) | Mutating |
| `node_dev_build` | `weave-dev build --target wasm` (subprocess, toolchain-scrubbed) | Process (high) |
| `node_dev_prove` | `weave-dev test` + contract lint | Process (high) |
| `node_dev_load` | pin the SHA-256, then `plugins.load` via control | **Load** (always asks, D77) |
| `node_dev_bench` | `weave-dev bench` | Process |
| `node_dev_promote` | move from `.silk/dev/` to a plugin root; new pin | Load |
| `node_dev_status` | read the workspace state | ReadOnly |

**Default target is WASM** (rule 4: unreviewed agent-written nodes run as WASM components
until promoted after human review). `promote` to a native `cdylib` is a separate,
human-only action in the Grant Manager. The agent cannot do it (D77, the floor nobody may lower).

D80 ("letting go before the handoff"): before `request_relaunch`, the agent's run ends and
its state is in the transcript, so the relaunched Weave can resume it.

---

## 10. `silk-models`

Target ~7–8k lines. Python sources: `graph_engine.py` (engine half lives in core),
`model_pool.py`, `model_endpoint.py`, `endpoint_settings.py`, `model_catalog.py`,
`model_fallback.py`, `model_errors.py` (classifier half), `session_affinity.py`,
`gguf_meta.py`, `hf_hub.py`, `hf_cache.py`, `pricing.py`, `llama_server.py`,
`rerank_server.py`/`rerank_pool.py` (client half), `embeddings.py`, `embed_prefixes.py`,
`systemone.py`, `classifier*.py`, `triage.py` (policy is core), `onnx_roles.py`.

### 10.1 Chat clients

```rust
#[async_trait] pub trait ChatClient: Send + Sync {
    async fn stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelDelta>>>;
    async fn tokenize(&self, text: &str) -> Result<u32>;     // exact when the backend has it, else estimator
    fn capabilities(&self) -> &Capabilities;
}
```

Implementations: `OpenAiCompat` (OpenAI, llama-server, OpenCode Zen/Go, vLLM, LM Studio,
litellm, custom), `Anthropic` (Messages API, native SSE events, tool use, prompt caching
headers), `Gemini` (`streamGenerateContent`), `Ollama` (`/api/chat` NDJSON). Each is
`reqwest` + `eventsource-stream` (or NDJSON lines). Tool-call deltas are normalized to one
`ModelDelta::ToolCall { index, id, name_part, args_part }`.

`model_errors.rs` classifies HTTP and stream failures into `Overflow`, `RateLimit {
retry_after }`, `Transient`, `Auth`, `BadRequest`, `Terminal`. That drives D40 (overflow →
compact) and D87 (transient → ask again with backoff; terminal → fail or go to the
successor, D89).

### 10.2 `GraphEngine`

It holds the history, builds the request (system prompt, history, tools native or fenced),
streams, appends the assistant turn (partial on stop), and reports `RequestStats {
prompt_tokens, completion_tokens, cached_tokens, ttft, tps, cost }`. It owns a pool
**session** for D47 affinity, released on *Clear context* (G17 stays closed: a test
checks that the slot is free after a clear).

### 10.3 `LlamaPoolManager` (`llama-server` b11361+)

- **Pre-boot:** `gguf_meta.rs` (~300 lines) parses GGUF v2/v3 headers: architecture,
  `context_length`, `embedding_length`, `pooling_type`, `block_count`, head counts, the chat
  template, and the rerank template, with no weights loaded. The Python version is 328
  lines; port it test for test against the same fixtures.
- **Sizing:** VRAM estimate = weights + KV (`n_ctx × n_layers × kv_heads × head_dim × 2 ×
  bytes(cache_type)`) per slot. `--parallel N` is chosen from the slot count the user set or
  from memory.
- **Spawn:** `llama-server -m <gguf> --host 127.0.0.1 --port 0 …`, then read the chosen port
  from its log line (or pick a free port first, since some builds do not support 0). Then
  `/health` polling with a backoff to ready. The child joins a Job Object.
- **Which binary:** in order, `SILK_LLAMA_SERVER`, then `~/.weave/silk/bin/llama-server[.exe]`,
  then `PATH`. The version is checked via `--version` (≥ b11361), and the backend
  (CUDA/Vulkan/CPU) is reported to the Pool Monitor node. Downloading a build is **not**
  automatic. The GGUF Loader node shows a *Get llama-server* action that opens the release
  page; the user downloads it themselves.
- **D47 affinity** (decided in D91: "affinity, and the hold is priced"): `SessionAffinity`
  is an LRU `conversation_id → slot_id`. Requests send `id_slot` + `cache_prompt: true`.
  Holding a slot has a price (it blocks others), so idle conversations lose their slot after
  `affinity_hold` (default from Python).
- **G6 (no recovery when the server dies):** the actor watches the child. On exit it marks
  in-flight requests `Transient` (so D87 asks again), restarts with the same args up to 3
  times per 5 minutes, then marks the pool `Failed` with the last 50 log lines on the Pool
  Monitor node.
- **G16 (the shared server truncates in-flight streams):** a reload or eject waits for
  in-flight streams up to 10 s, then cuts them with a `Transient` error, never silently.
- **Endpoints used:** `/v1/chat/completions` (SSE, grammar, `json_schema`, tools),
  `/v1/embeddings`, `/v1/rerank`, `/tokenize`, `/v1/systemone`, `/slots`, `/metrics`.
  Qwen3 causal rerankers without a classification head are scored client-side through
  `/v1/completions` with `logprobs` (yes/no token log-odds).

### 10.4 Hugging Face

- `hf_cache.rs`: reads the standard HF cache layout (`models--org--name/snapshots/<rev>/`),
  honouring `HF_HOME` and `HF_HUB_CACHE`. It shares code with `bobine::hub_cache` if that
  becomes public API; otherwise it is a 300-line port.
- `hf_hub.rs`: resolves `org/name:file.gguf@rev`, lists files and quantizations, and
  downloads with resume (HTTP range), progress, and a SHA-256 check against the LFS pointer.
  Downloads only run when the user presses *Download* on the HF Download node (the
  "explicit permission" rule: the node shows file name, size and source before it starts).
  A token is a `SecretName` (D22).

### 10.5 Model catalog, endpoints, OpenCode, fallback, pricing

- `model_catalog.rs`: known models (aliases, context, capabilities, pricing), shipped as
  JSON, overridable in `~/.weave/silk/models.json`.
- `endpoint_settings.rs` + the **Endpoint** node: provider presets (OpenAI, Anthropic,
  Gemini, OpenRouter, Ollama, LM Studio, OpenCode Zen/Go, Custom).
- **OpenCode Zen / Go** nodes (`opencode_endpoint.py`, 565 lines): provider-specific model
  listing and auth, kept as two kinds over `OpenAiCompat`.
- `model_fallback.rs`: a `Chain` handle. D87 retries transient errors on the same model;
  terminal errors go to the next one, with `model.switch` events. D89's `successor` is the
  single-step version of this.
- `pricing.rs`: per-million prices, cached-input discounts, and the currency.

### 10.6 Classifier, Ensemble, System-1 (D-S8, `22-classifier.md`)

- **One question format**: `QuestionSpec { question, options | bands, temperature }`.
- **A chain of backends**: `Rules` (regex/keyword, instant), `SystemOne` (llama-server
  `/v1/systemone` or `silk-onnx-serve` `/v1/systemone`, i.e. embroider `decide`/`laya`),
  `Llm` (a chat model with a grammar). Each answers with a confidence; below the threshold,
  it falls through to the next.
- **Three consumers**: `triage` (the `triage` level picks a role or model before the run),
  `ToolboxBound` hooks (e.g. "deny `delete_file` when the classifier says *destructive* with
  p > 0.8"), and the `classify` tool.
- **Calibration**: per-band thresholds from the bands table (`widgets/bands_table.py` → an
  editable Lace Table control), and the meter (counts per band) on the node display.
- The **Classifier Loader** and **Jev Loader** produce a `classifier_model`. The Ensemble
  node votes over several.

---

## 11. Sidecars

### 11.1 `llama-server`

This is a sidecar we do not build. §10.3 covers it. The plan for packaging (Phase 6, M8):
a **pinned sidecar manifest** (tested release tag + SHA-256 per backend: CUDA 12 / Vulkan /
CPU, alongside `okf`), fetched via `weave-dev sidecar install` or an optional download in
the installer and placed in `<install>/sidecars/llama-server/`.

### 11.2 `silk-onnx-serve` (new binary, ~2–2.5k lines)

```text
silk-onnx-serve [--listen 127.0.0.1:0 | --host <h> --port <p>] [--cache-dir <hub cache>]
                [--model <id>]... [--device auto|cpu|cuda] [--precision auto|fp32|fp16|int8|q8]
                [--revision <rev>] [--dim <n>] [--max-length <n>] [--idle 600] [--token-stdin]
  (as built; `--models-dir` is an alias of `--cache-dir`; Silk's manager starts hosts with
   `--idle 0 --token-stdin`; the routes below are the original sketch, `main.rs --help` and
   the crate README list the built ones, including `/views/{handle_id}/…`)
  GET  /health                      → {ok, ort_version, providers, loaded:[…]}
  GET  /v1/models                   → embroider ids + space pins (for okf "embed_identity=auto")
  POST /v1/embeddings               → OpenAI shape; model = embroider id
  POST /v1/images/embeddings        → vision partner, same space as its text model
  POST /v1/rerank                   → Cohere/Jina shape
  POST /v1/systemone                → embroider decide / decider2b / laya
  POST /tokenize                    → token counts with the model's tokenizer
  POST /v1/convert                  → bobine: PDF/DOCX/PPTX/XLSX/HTML/JATS → Markdown (+ assets)
  POST /admin/load | /admin/unload  → explicit model management (refcounts from Silk)
```

- `axum` + `tokio`. Model sessions sit in an `Arc<RwLock<HashMap<ModelId, Loaded>>>`;
  inference runs on `spawn_blocking`, because ORT sessions are synchronous.
- `embroider::configure_runtime` is called once with the device policy. `runtime_report`
  goes to `/health`.
- **One process per device policy**, shared by every node that names the same model.
  Weights are loaded once (the "Lane B" property, §12).
- `OnnxSidecarManager` starts it on first use, refcounts models, unloads after the idle
  timeout and stops the process when nothing is loaded. On Windows it is in a Job Object.
- It replaces Python's `embroider_pool.py`, `onnx_runtime.py`, `bobine_pool.py`,
  `bobine_server.py`, `bobine_worker.py`, `rerank_server.py` (ONNX half) and the Python
  `embroider.serve` module.
- **Converter node ports** (`document_nodes.py`, 673 lines: Document, Excel and JATS
  converters, Converter Settings) call `/v1/convert`. Progress is streamed with
  `ctx.progress`, using a chunked response (`application/x-ndjson`: progress lines, then the
  result).

---

## 12. `silk-okf`

*What Silk needs from OKFgraph and embroider for this crate is listed item by item, with
acceptance checks, in [`OKFGRAPH_INTEGRATION_PLAN.md`](OKFGRAPH_INTEGRATION_PLAN.md).*

Target ~2–2.5k lines (Python: `okf_graph.py` 996, `okf_wiring.py` 648, `okf_knowledge.py`,
`knowledge_kinds.py`, `embed_prefixes.py`, plus the duplicated model tables). The
master plan's claim of "deleting ~1,850 lines of duplicated Python tables" holds: those
tables become `okfgraph::meta`.

### 12.1 What links in-process

Only `okfgraph` with `features = ["client"]` (R4): the async `okfgraph::client::OkfClient`,
model tables, pin checks and settings types. **No LadybugDB, no ORT.**

- `OkfClient::connect(db, timeout)` discovers the daemon, checks `/health`, checks the
  `okf-ops/1` contract major, and reads the bearer token through the discovery record.
- Model tables come from `okfgraph::meta::models`: `embed_models`, `vision_models`,
  `rerank_models`, `family_ladder` and `DIM_RANGE`. That replaces `KNOWN_MODELS`,
  `VISION_MODELS` and the model ladders.
- Typed op params live in `okfgraph::meta::contract` (the trait `Op`).

### 12.2 `OkfDaemonManager`

- Key = the canonical `.okfgraph/okfgraph.db` path.
- `ensure(db)` calls `OkfClient::connect(db, 300ms)`. It reads the discovery record
  `<db>.serve.json` next to the db. If a live daemon answers `/health`, it is used, whoever
  started it (CLI, `okf-mcp`, another Weave window). The record is format 1: `url`, `pid`,
  the canonical `db_path`, `started_at`, `version`, `contract`, `auth` and `token_file`. The
  token itself is in `<db>.serve.token`.
- `connect` answers `CONTRACT_MISMATCH`, not `None`, for a daemon with another contract
  major, because that daemon still holds the lock.
- Otherwise the manager spawns
  `okf serve --db <db> --port 0 --idle-exit <secs> --settings <file>`. Exit code 3 plus one
  JSON line on stderr (`{kind: "locked", code, db_path, holder_pid, holder_url, fix}`) means
  another process holds the lock: the manager connects to the holder instead of retrying.
- **Stopping is by leases.** Silk takes a lease (`POST /leases`), renews it every ttl/3
  (ttl 60 s) and releases it (`DELETE /leases/{id}`) on shutdown. It starts its daemons with
  `--idle-exit`, so a daemon exits by itself when no lease, no running job and no request
  remain. Silk never kills a daemon. `/health` reports `leases`, `jobs`, `idle_exit` and
  `auth`. `POST /admin/shutdown` (token) exists, but Silk does not need it for a normal
  shutdown.
- **Which `okf`:** `SILK_OKF`, then `~/.weave/silk/bin/okf[.exe]`, then `PATH`. Accept a
  daemon or binary whose `contract` major matches (`okf-ops/1`). Read it from `/health`, and
  from `okf --version --json` (OKF-10, okfgraph 0.18.1). Silk's CI job `okf-live` runs the live
  gate against the release archive.

### 12.3 The three lanes

Lane config goes through a settings file: `okf serve --settings <file.json>`. The names are
okfgraph's settings names, and the schema comes from `okfgraph::meta::settings::schema()`.
The columns below are settings, not per-lane CLI flags.

| Lane | When | Settings | Space pin |
|---|---|---|---|
| **A — unwired** | Knowledge Graph node has no embedder wired | none (built-in embroider `embeddinggemma` + optional vision, warm bobine) | from okfgraph's own table |
| **B — shared ONNX** | an `onnx_embedder` wired; the same model also used by Memory / Classifier | `backend = external`, `endpoint_url = <silk-onnx-serve>/v1`, `embed_identity = auto` | verified via `GET /v1/models`; `abs = 0` vector parity with in-process embroider (a test) |
| **C — GGUF** | an Embedder Loader (GGUF) wired | `backend = external`, `endpoint_url = <llama-server>/v1`, `embed_counter = server-tokenize` | `gguf/<stem>+p<6hex>:<dim>`, built from llama-server's `GET /v1/models` (`data[].meta`), not from the GGUF file header |

Rerankers follow the same lanes (`rerank_*` settings). A **lane change** on an existing DB
with a different space pin is refused as category `space_mismatch`, with
`fields.{lane, db_pin, engine_pin}`. `/health.pins` shows `db_pin` against `engine_pin` per
lane before any op fails. The node surfaces the refusal and offers a *Re-embed* action: a
job (`POST /jobs/reembed`) with SSE progress at `GET /jobs/{id}/events` and cancel. While a
job runs, writes answer 409 `JOB_IN_PROGRESS`.

### 12.4 Ops used

`search`, `get_by_id`, `traverse`, `list_directory`, `import_files`, `import_file`, `update`,
`supersede`, `delete`, `recover_deleted`, `purge_deleted`, `reembed`, `reindex`, `diff`,
`lint`, `export_bundle`, `export_concept`, `list_images`, `get_image`, `list_broken_links`,
`repair_links`, `sync`, `produce`. Typed request and response structs live in
`okfgraph::meta::contract` (0.17+). Each op is one `POST /ops/<op>`. Silk runs okfgraph's
recorded fixtures `tests/contract/okf-ops-1/` too.

---

## 13. `silk-mcp`

Target ~2.5–3k lines (Python: `mcp_session.py` 563, `mcp_toolset.py` 1191, `mcp_reach.py`,
plus nodes `mcp_server.py`, `mcp_aggregator.py`).

- **Transport**: `rmcp` client over stdio (child process, scrubbed env, Job Object) and
  Streamable HTTP (with SSE fallback for older servers). It runs on the shared tokio
  runtime. Python's background-thread-per-loop goes away.
- **Sessions are node-owned and persistent** (D19–D21). The `McpSupervisor` key is
  `(node_uid, server_id)`. A session opens when the MCP Server node evaluates and stays open
  across runs. It closes when the node is deleted or its config changes. On a crash it
  reconnects with a backoff, and the node shows the state.
- **Credentials by name** (D22): `SecretName("GITHUB_TOKEN")`, resolved at connect time from
  the environment or `~/.weave/silk/secrets.json`. It is never in the `.weave` file. A
  missing secret is a node error that says where to put it.
- **Namespacing**: `<server_id>__<tool>`, always. Collisions across servers are impossible
  by construction.
- **The Aggregator** merges bundles and applies `disabled_tools`. Its checkable ToolTree is
  the same Lace tree as the ToolBox's.
- **`mcp_reach`**: per tool, `readOnlyHint` / `destructiveHint` / `openWorldHint` map to a
  floor (`ReadOnly` / `Mutating` / `External`). With no annotations, the floor is
  `External`. The per-server *reach report* (what the server can touch) shows in the MCP
  Server node's display.
- **Resources and prompts**: listed in the node display (read-only) in Phase 4; exposing
  them to the model is M-S10.
- `silk-cli mcp-check <config>`: connect, list, call a probe, and print the reach report.
  This is used for support and CI.

---

## 14. `silk-acp`

Target ~1.5–2k lines. New, with nothing to port from Python. It is built on the official
`agent-client-protocol` crate over `silk-runtime`.

### 14.1 Silk as an ACP agent (`silk-cli acp`)

| ACP | Silk |
|---|---|
| `initialize` | capabilities: `loadSession: true`, prompt content types text + resource links + images (if the model has vision), `mcpServers` accepted |
| `session/new { cwd, mcpServers }` | a new transcript conversation; `FileGrants` = `{cwd: ReadWrite}` (narrowable by config); the given MCP servers are opened as session-owned (not node-owned) |
| `session/prompt` | one `AgentLoop` run; `StreamEvent` → `session/update` (`agent_message_chunk`, `tool_call`, `tool_call_update` with diffs from `similar`, `plan` from the task ledger) |
| `session/request_permission` | `DecisionScope` answerer: the ACP client answers; its option ids map to `Deny`/`AllowOnce`/`AllowRun`/`AllowAlways` |
| `session/cancel` | `RunControl::request_stop(force = true)` |
| `session/load` | `TranscriptLedger::build_context` + replay of the conversation as `session/update` messages |
| `fs/read_text_file`, `fs/write_text_file` (client capabilities) | when the client offers them, file tools go through the client (it sees unsaved buffers) **after** the `FileGrants` check |
| `terminal/*` | when the client offers it, toolchain commands may run in the client's terminal |

Configuration is `~/.weave/silk/acp.toml`: the default model, role, toolset preset and
grants. Zed, for example, starts `silk-cli acp` as an external agent.

### 14.2 Silk driving external ACP agents

A new `AcpAgent` worker kind: an orchestrator worker that is an external ACP agent
(Claude Code via its ACP adapter, Gemini CLI, Codex). Silk is the *client*:
`session/request_permission` from that agent goes into Silk's `RelaySeam` (the human sees it
in the DecisionStrip, labelled with the chain), and the agent's file access is limited by the
worker's `FileGrants` (Silk answers `fs/*` itself, inside the sandbox). This is M-S10 (new
topologies) in the schedule, with the protocol layer built in Phase 3.

### 14.3 AHP

AHP (Agent Host Protocol) lets **several clients share one live agent session**: the GPUI
window, a web page, a phone, an editor. The host owns the session state. Clients get a
snapshot plus an ordered stream of actions (`serverSeq`), catch up after a disconnect with
`lastSeenServerSeq`, and any authorised client can send a message, cancel, or answer a tool
confirmation (the host takes the first valid answer).

An adapter (`silk-ahp`, a WebSocket server over `SilkRuntime`) would map:

| Silk | AHP |
|---|---|
| a run | `chat/turnStarted` → `chat/delta`, `chat/toolCall*` → `chat/turnComplete` |
| `RunControl` queue / steer / interrupt / stop | pending messages, turn ownership, `chat/turnCancelled` |
| `DecisionRegistry` | `chat/toolCallReady` → `chat/toolCallConfirmed` |
| `TranscriptLedger` | snapshots and replay |

**Why it is not scheduled.** Nothing in the current product needs it. With one
`weave-gpui` window, the DecisionStrip and Inbox already show every session, and
`weave-control` already lets several clients edit the same *graph*. AHP only pays off when
several front ends must share one *agent session*. It is also a large commitment: state
trees with reducers, action schemas, snapshots, transport auth and per-session access
rules. AHP is young, and parts of it are marked early development. Its "any client may
answer" rule also needs care, because Silk today lets only the asking node or its mirror
answer a decision.

**What Phase 3 does so it can follow cheaply:** the transcript store holds full turns, the
event envelope has a gap-free `seq`, and decisions have stable ids. The trigger to schedule
it is a real second front end (web or mobile) that must join a running agent session.

---

## 15. `silk-nodes`

Target ~8–10k lines (Python `nodes/`: 16k lines, much of it Qt layout).

### 15.1 The reconciled inventory (40 classes → 38 kinds + 2 aliases)

**As built (Silk `v0.3.0`, the tag Weave pins): `silk-nodes` ships 53 kinds** — the 38 of M-S9,
the 14 M-S10 kinds, and `silk.vram_manager` — with 23 port types in `silk-wire`. The 40 V6 class
names below are *refused* on the catalog (`LEGACY_V6_CLASSES`), not aliased (§18, M-S9d), so the
`supersedes` column is the plan-time design and this table stays the plan-time record.

Kind ids are `silk.<name>`. Each kind's declaration has `supersedes: ["<V6 class>"]`, so V6
graphs load through Weave's existing mechanism. **Form** means how it renders:
*D* = a pure declaration with Lace controls only; *R* = declaration plus a `silk-gpui`
`BodyRenderer`; *C* = declaration plus a custom `ControlRenderer` for one field.

| # | V6 class (file) | Rust kind | Form | In → Out (port types) | Notes |
|---:|---|---|---|---|---|
| 1 | `SilkAgentNode` (agent.py, 1440) | `silk.agent` | **R** | model_handle, silk_toolset, silk_role, system_prompt, user_prompt, agent_message (inbox), run (exec), gen_params → response, agent_message (outbox), events, done | resident; `AgentBodyView` (§16.2); state = transcript conv id + fallback history |
| 2 | `SilkOrchestratorNode` (orchestrator.py) | `silk.orchestrator` | **R** | as Agent + silk_workers | same body, with a worker tree in the RunQueueView |
| 3 | `SilkWorkerNode` (worker.py) | `silk.worker` | D | silk_workers (chain in), model_handle, silk_role → silk_workers | |
| 4 | `SilkPromptNode` (prompt.py) | `silk.prompt` | **R** | → chat (exec + payload), text | composer with Send / Queue / Steer / Interrupt / Stop / Clear |
| 5 | `ChatDisplayNode` (chat_display.py) | `silk.chat_display` | D | events → — | `Display(format="markdown")`, streamed via `ctx.stream` |
| 6 | `SilkToolBoxNode` (toolbox.py) | `silk.toolbox` | **C** | dirpath_list, toolchains, mcp_servers → silk_toolbox | ToolTree control + hook popover + PresetBar; `seen_tools` state kept |
| 7 | `SilkToolSetNode` (toolset.py) | `silk.toolset` | **C** | silk_toolbox, file_permissions → silk_toolset | ToolTree (checkable) |
| 8 | `SilkRoleNode` (role.py) | `silk.role` | **C** | silk_toolset, gen_params → silk_role | hook popover, PresetBar, instructions in a Markdown control |
| 9 | `ToolchainNode` (toolchain.py) | `silk.toolchain` | **C** | toolchains → toolchains | ToolchainList control (editable table + probe status) |
| 10 | `SilkTaskNode` (task.py) | `silk.task` | D | → silk_plan | names a plan outright (D23) |
| 11 | `SilkTaskHubNode` (task_hub.py) | `silk.task_hub` | D | silk_plan → silk_plan, events | multi-agent board (D58) |
| 12 | `SilkPlanViewerNode` (plan_viewer.py) | `silk.plan_viewer` | D | silk_plan / events → — | `Display(markdown)` via mordant + sign-off `Action`s |
| 13 | `SilkHookMonitorNode` (hook_monitor.py) | `silk.hook_monitor` | D | events → — | `Display(table)`, filter by type |
| 14 | `GGUFLNode` (gguf_loader.py, 1058) | `silk.gguf_loader` | D | → model_handle, pool_info | GGUF header summary display; ctx/slots/n_gpu_layers clamped by `gguf_meta` (no more "unclamped spinbox defaults") |
| 15 | `PoolMonitorNode` (pool_monitor.py) | `silk.pool_monitor` | D | model_handle → — | live `Display(table)` from `LlamaPoolManager::status` |
| 16 | `AgentInferenceSettingsNode` (inference_settings.py) | `silk.inference_settings` | D | → gen_params | `show_when` per backend |
| 17 | `SilkEndpointNode` (endpoint.py) | `silk.endpoint` | D | → endpoint | provider Choice, base URL, secret *name* |
| 18 | `SilkModelNode` (endpoint.py + model_picker.py) | `silk.model` | **C** | endpoint → model_handle | model picker control (searchable list from the provider's `/models`) |
| 19 | `SilkModelEndpointNode` (model_endpoint.py) | `silk.model_endpoint` | D | → model_handle | one-node remote model (D45) |
| 20 | `SilkOpenCodeZenNode` (opencode_endpoint.py) | `silk.opencode_zen` | D | → model_handle | |
| 21 | `SilkOpenCodeGoNode` (opencode_endpoint.py) | `silk.opencode_go` | D | → model_handle | |
| 22 | `SilkModelFallbackNode` (model_fallback.py) | `silk.model_fallback` | D | model_handle ×N (dynamic inputs) → model_handle | Chain route (D87/D89) |
| 23 | `SilkHFCacheNode` (hf_cache_loader.py) | `silk.hf_cache` | D | → path | lists cached repos and files |
| 24 | `SilkHFDownloadNode` (hf_download.py, 920) | `silk.hf_download` | D | → path | `Action("Download")` with size/source shown first; `Progress` |
| 25 | `EmbedderLoaderNode` (embedder_loader.py) | `silk.embedder_loader` | D | → onnx_embedder \| model_handle (embedding) | GGUF lane C or ONNX lane B by file type |
| 26 | `RerankerLoaderNode` (reranker_loader.py) | `silk.reranker_loader` | D | → reranker_model | |
| 27 | `OnnxLoaderNode` (onnx_model_loader.py) | `silk.onnx_loader` | D | → onnx_embedder / reranker_model / image_model / classifier_model (by role) | `role` Choice; dynamic output type |
| 28 | `SilkOnnxEmbedderNode` (onnx_loader.py) | — | alias | | `supersedes` → `silk.onnx_loader {role: embedding}` |
| 29 | `SilkOnnxRerankerNode` (onnx_loader.py) | — | alias | | `supersedes` → `silk.onnx_loader {role: reranker}` |
| 30 | `ClassifierLoaderNode` (classifier_loader.py) | `silk.classifier_loader` | D | → classifier_model | |
| 31 | `JevLoaderNode` (jev_loader.py) | `silk.jev_loader` | D | → classifier_model | hosted endpoint variant |
| 32 | `SilkClassifierNode` (classifier.py) | `silk.classifier` | **C** | classifier_model ×N → silk_classifier | BandsTable control (editable table) |
| 33 | `SilkEnsembleNode` (ensemble.py) | `silk.ensemble` | D | classifier_model ×N → classifier_model | |
| 34 | `SilkKnowledgeGraphNode` (knowledge_graph.py, 841) | `silk.knowledge_graph` | D | onnx_embedder?, reranker_model?, image_model? → okf_graph | lane display, *Re-embed* action |
| 35 | `SilkMCPServerNode` (mcp_server.py) | `silk.mcp_server` | D | → mcp_servers | stdio/HTTP Choice, command, args (TextList), env (Table of names), reach report display |
| 36 | `SilkMCPAggregatorNode` (mcp_aggregator.py) | `silk.mcp_aggregator` | **C** | mcp_servers ×N → mcp_servers | ToolTree for `disabled_tools` |
| 37 | `SilkDocumentConverterNode` (document_nodes.py) | `silk.document_converter` | D | path, bobine_settings → string (markdown), assets | progress streamed |
| 38 | `SilkExcelConverterNode` | `silk.excel_converter` | D | path, bobine_settings → table, string | |
| 39 | `SilkJatsConverterNode` | `silk.jats_converter` | D | path → string | |
| 40 | `SilkConverterSettingsNode` | `silk.converter_settings` | D | → bobine_settings | |
| — | (`graph_canvas.py`: not a node) | — | — | — | the Qt resolver for D70; dropped (§4.3) |

That gives **38 kinds plus 2 aliases = 40 classes**. Of the 38 kinds, **3 use R** (Agent,
Orchestrator, Prompt; the DecisionStrip lives inside the Agent/Orchestrator body) and
**7 use C** (ToolBox, ToolSet, Role, Toolchain, Model, Classifier, MCPAggregator; the
ToolTree is one control shared by four of them). The other **28** are pure declarations.

### 15.2 `SilkKernel`

```rust
pub trait SilkKernel: Send {
    fn declaration() -> serde_json::Value where Self: Sized;         // weave-declaration-1, with supersedes
    fn compute(&mut self, inputs: &PortValues, cx: &mut SilkCx<'_>) -> Result<Outputs, NodeError>;
    fn get_state(&self) -> serde_json::Value { Value::Null }
    fn set_state(&mut self, _s: &serde_json::Value) {}
    fn migrate_state(_from_version: u32, s: serde_json::Value) -> serde_json::Value where Self: Sized { s }  // V6
    fn on_action(&mut self, _a: &str, _cx: &mut SilkCx<'_>) -> Result<ActionOutcome, NodeError> { Ok(Default::default()) }
    fn facts(&self, _inputs: &PortValues) -> Option<serde_json::Value> { None }  // dynamic ports (fallback ×N)
}
pub struct SilkCx<'a> { pub runtime: &'a Arc<SilkRuntime>, pub node_uid: &'a str, pub live: &'a mut dyn LiveSink, … }
pub trait LiveSink { fn display(&mut self, n: &str, v: Value); fn stream(&mut self, port: &str, v: Value); fn progress(&mut self, p: f64, msg: Option<&str>); fn pulse(&mut self, port: &str, v: Value); }
```

`weave-silk` implements `LiveSink` over `weave_core::Context`, and `SilkKernel` → `Kernel`.
`silk-cli` implements `LiveSink` by printing.

### 15.3 How the Agent node runs inside Weave's `Flight`: detached runs

**The problem with the simple way.** `Flight` runs every node job on Weave's one compute
pool (`weave_core::budget::pool()`, a rayon pool with one thread per core). If `compute()`
just waited for the whole agent run, then:

- each running agent would hold one compute thread for minutes, mostly *idle*: waiting for
  tokens, for a tool, or for a person to answer a decision;
- on an 8-core machine, 8 agents waiting for approvals would stop the whole graph: no NumPy,
  Polars or stdlib node could run at all;
- `graph.evaluate`, `node.trigger`, an action button and a graph load all wait for running
  jobs to finish (`Flight::collect` until idle). So one long agent run would freeze every
  button press in the app;
- an upstream edit cancels a running job. For an agent that would throw away a run.

**The design.** An agent never holds a compute thread while it waits.

1. `compute()` builds the `AgentLoop`, registers the run in `RunRegistry`, **spawns it as a
   tokio task**, and returns at once with `KernelOutput::Detached { run: RunToken }`. That
   takes milliseconds.
2. The node is in a new state, **`Running (detached)`**. Flight does not count it as a job,
   so `collect` does not wait for it, buttons and evaluations elsewhere work, and the compute
   pool is free. Nodes *downstream* of it stay waiting, as they should: their input is not
   ready yet.
3. While it runs, the task sends live frames through the same `LiveFrame` channel that jobs
   use (Flight already drains it every tick), so streaming text, displays, progress and
   events look exactly the same to the UI.
4. When the run ends, the task sends a **completion** (`outputs`, `pulses`, the new state)
   on that channel. On its next tick Flight applies it the way it applies a finished job
   (`Engine::finish`): outputs are set, `done` pulses, downstream nodes become ready.
5. Model streaming and MCP/HTTP tools are async, so thousands of them fit on a few tokio
   threads. Blocking tools (ripgrep, file IO, conversions) run on tokio's own blocking pool.
   Neither touches Weave's compute pool, so agents never block each other or the graph.

**Edits while running.** An upstream edit does not cancel a detached run (unlike a normal
job). The node shows *inputs changed* and offers *Stop and re-run*. A person stops a run
with the StopEscalation button, never by accident.

**Saving and closing.** Saving the graph while an agent runs saves its last finished state
plus the transcript conversation id. Closing the window force-stops runs (§4.1), and the
transcript keeps what happened.

**What Weave needs** is listed in §17.3 (a `Detached` outcome, the completion frame, and the
state). This is the same seam any long-lived node wants: a file watcher, a serial-port
reader, a long simulation. So it belongs in `weave-core`, not in `weave-silk`.

For each event of the run:
  - `model.delta` → `ctx.stream("response", chunk)` + `ctx.display("chat", …)`, coalesced to
    ≤ 30 Hz;
  - `decision.request` → `ctx.display("decision", …)` (the DecisionStrip reads it; the
    answer comes back via `silk.decisions.answer` on the control namespace, which never
    touches the engine mutex: §4.2 master plan);
  - `plan.summary` / `tool.*` → `ctx.stream("events", ev)`;
  - `cost.update` → `ctx.display("cost", …)`.
- At the end, outputs `response`, `outbox`, `done` pulse; `RunControl::take_queued()` →
  if anything is queued, the node asks for re-evaluation (an `ActionOutcome::Reevaluate`),
  which runs the next prompt. This is Python's "the node takes queued prompts when the run
  ends".
- **Resident**: the node's kernel lives across evaluations (the transcript conv id, the
  engine and its pool session). `get_state` saves `{conv_id, history_fallback, …}`.

### 15.4 What M-S9a found (2026-12-03)

`crates/silk-nodes` holds the seam (§15.2), the registry, the §5.3 validators, the
schema copy and the V6 fixture harness. It also holds the 28 form-D kinds. Each kind is
held to its V6 class by `every_kind_mirrors_its_v6_class`, and every deliberate
difference is a `PARITY_EXCEPTIONS` row that states its reason. `PENDING` is the 10 R/C
classes (§15.1 rows 1, 2, 4, 6–9, 18, 32, 36). The crate's README is the "add a kind"
checklist. Corrections and open items:

- **§15.2 as built:**
  - `declaration()` and `migrate_state` are associated functions, which a
    `dyn SilkKernel` cannot call, so `KindEntry` carries the text and a
    `fn(u32, Value) -> Value`.
  - `SilkCx::detached` lets a kind that needs no resource run without a runtime.
  - `SilkCx::wait(what, timeout, future)` is the one bridge from a sync `compute` to the
    async runtime: it spawns, then waits on a channel with a bound, so it is safe on any
    thread. No kernel calls `block_on`.
  - `LiveSink::progress` takes `f64`; `weave_core::Context::progress` takes an `i32`, so
    the adapter rounds.
- **§15.1's In → Out column is shorthand.** The V6 references in
  `crates/silk-nodes/reference/v6/declarations/` are the truth, and the parity test
  enforces them. Rows that are wrong:
  - Row 3 (Worker) leaves out `toolset`, `description` and `budget`.
  - Row 11 (Task Hub) is `roots, event, refresh → plans_json, pending`.
  - Row 12 (Plan Viewer) has four inputs and three outputs.
  - Row 12's "sign-off `Action`s" no longer exist: D31–D33 removed parked sign-off, so
    the viewer has only Refresh.
- **§5 wire shapes (locked in M-S9a.1, 2026-12-04):**
  - **`PlanRef` on the wire** is Python's `{root, db_path, plan_id, label}`, not
    §5.1's `{ledger, plan_id}`.
  - **Chat vs. Embedder wire split (Option A, locked):** `model_handle` is now strictly
    `silk_models::ModelHandle` (`{route, alias, capabilities, context_len, pricing,
    successor}`), validated by serde deserialization + `is_wired()`. Because
    `ModelRoute::Chain(Vec<ModelHandle>)` cannot be internally tagged by serde, chains
    are emitted as linked `ModelHandle::successor` links (which `flatten()` reads back
    as the same ordered list). Embedding loaders (`silk.onnx_loader` embedding role,
    `silk.embedder_loader`) and `silk.knowledge_graph.embedder` now use the dedicated
    port type **`embedder_model`** (port #23 in `silk-wire`, no colour).
  - **Event ports (locked):** The four event sinks (`silk.chat_display`,
    `silk.hook_monitor`, `silk.plan_viewer`, `silk.task_hub`) now declare `events`
    instead of `dict`.
  - **Declaration schema (locked):** `weave-declaration-1` stays strict
    (`BIDIRECTIONAL`, `label` omitted when absent). V6 reference files remain historical
    snapshots.
- **M-S9a.1 hardening (2026-12-04, Silk `5b0d930`):**
  - **Knowledge Graph Lane A:** `silk-okf` re-exports `okfgraph::meta::models`;
    `silk-nodes` links `silk-okf` and `tokio` (zero new transitive deps).
    `silk.knowledge_graph` builds a validated `LaneConfig` and calls
    `OkfDaemonManager::ensure_with` for all Lane A configs (`model_id`, `dim`, `device`,
    `precision`, `bundle_root`), and refuses Lanes B/C, wired reranker/image hosts, and
    custom `executable` overrides before touching the runtime.
  - **`onnx_roles.rs` dedup:** Embedding, rerank, and vision tables come from
    `silk_okf::models` (keeping Silk's default-first order and `DECIDE_MODELS`); `"int8"`
    removed from `IMAGE_PRECISIONS`.
  - **`silk.gguf_loader`:** Emits `["--flash-attn", "on"]` for `llama-server` b11361+.
  - **`SilkCx::wait`:** Guards `block_in_place` by `RuntimeFlavor::MultiThread`, aborts
    the spawned `JoinHandle` on timeout, and distinguishes `Disconnected` (panicked task)
    from `Timeout`.
  - **Native GPUI controls:** All 40 standard `"kind": "widget"` controls across 16
    declarations converted (`SyncButton` ×15 → `action`, `PathHistoryPicker` ×12 &
    `PathPickerWidget` ×6 → `path`, `QSlider` ×6 → `int`, `_SharedCombo` ×1 → `choice`),
    with `btn_*` dropped from the four affected `migrate/*.rs` tables and `on_action` +
    `gguf_pool::eject` implemented across all 10 affected kernels. `silk.ensemble` and
    `silk.inference_settings` are reclassified as **Form C** (leaving only their 3
    `PresetBarWidget`/`BandsTableWidget` controls for M-S9b).
- **M-S9b completed (2026-12-04, Weave `ba40c37`, Silk `bef6450`):**
  1. **Weave detached runs (§15.3 / §17.3, Weave `ba40c37`):** `weave-core` and
     `weave-control` gained `KernelOutput::Detached { token }`, `LiveEffect::Complete` /
     `DetachedOutcome`, `Context::live_handle() -> Option<LiveHandle>`,
     `Kernel::cancel_detached`, `Engine::{is_detached, detached, inputs_changed,
     finish_detached, cancel_detached, cancel_all_detached, predecessors}`, and
     `Flight` / `Control` detached handling (`node.describe` carries `detached` &
     `inputs_changed`, `graph.start` carries `detached`, 205 tests passing).
  2. **Silk real services & `SilkKernel::shape()` (Silk `e4234c8`):** `SilkShape` /
     `PortShape` + `SilkKernel::shape()` wired on `silk.model_fallback`; KG Lanes B
     (shared ONNX lease pinning with release on unwire/lane switch) & C (GGUF pool);
     `OnnxConverterLease` `POST /v1/convert` + `GET /v1/models` wired across the
     document/Excel/JATS converters & settings Check; `silk.hf_download` preview/armed
     Hub transfer; `PoolState`/`PoolStatus`/`AffinityReport` `Serialize`; live `cx.wait`
     tempdir `TaskLedger` & MCP tests.
  3. **All 7 Form C kinds + 0 `widget_class` (Silk `90a7b2a`):** `silk.toolbox`,
     `silk.toolset`, `silk.role`, `silk.toolchain`, `silk.model`, `silk.classifier`, and
     `silk.mcp_aggregator` landed, plus `silk.ensemble` & `silk.inference_settings`
     upgraded to `x-silk.preset` / `x-silk.bands` (0 `"widget_class"` across all
     declarations).
  4. **`crates/silk-gpui` (§16, Silk `bc8abb8`):** Pure GPUI/Lace front end over
     `SilkUiBackend` + `FakeBackend`: `AgentBodyView`, `RunQueueView`, `DecisionStrip`,
     `StopEscalation`, `PromptComposer`, all six `x-silk.*` controls (`tool_tree`,
     `hooks`, `preset`, `toolchains`, `bands`, `model_picker`), `DecisionInboxDock`,
     `GrantManagerDock`, `NodeWhitelist`, and `AgentAccessMenu` (26 GPUI `TestAppContext`
     view & control tests passing; `gpui-kit = "=0.8.0"` pinned to match Weave).
  5. **Detached-run seam + final 3 Form R kinds (Silk `07a17bc` + `bef6450`):**
     `ComputeOutcome::{Done, Detached}`, `DetachedOutcome`, `DetachedLive`,
     `compute_or_detach`, `cancel_detached`, `on_pulse`, and `RecordingDetachedLive` in
     `silk-nodes`; `silk.agent`, `silk.orchestrator` (roster + `list_workers` /
     `delegate` / `delegate_parallel` + `RunControl::child` + shared `UsageLimits` +
     `max_depth` 1..=8 & cycle guard), and `silk.prompt` (`chat` exec pulse protocol,
     8 s press-twice stop, 50-entry history). **`PENDING = &[]`** — all **38/38** Silk
     kinds (28 D + 7 C + 3 R = 40/40 V6 classes) registered; **1,367 passed / 0 failed**
     across the full Silk workspace, `clippy --workspace --all-targets -- -D warnings`
     clean, and `cargo xtask pins --weave` ok.
- **M-S9c completed (2026-12-04, Weave `48105ff` + `3e974cc` + `2749070`):**
  1. **Weave core & control seams (`48105ff`):** `Hooks::wants_pulse`/`on_pulse`,
     `Hooks::wants_stream`/`on_stream` + `UiEffect::Stream` (live mid-run downstream
     forwarding with 8-hop cycle guard), `Catalog` `meta.supersedes` lookup;
     `weave-control 1.1-draft` methods `node.state`, `view.select`, `view.focus`,
     `app.request_relaunch` (D79), optional `origin` undo-label prefixing on `graph.apply`,
     and blessed `1.1-draft/methods.json` (with frozen `1.0` untouched).
  2. **`crates/weave-silk` (`3e974cc` + `2749070`):** Single acyclic crate (`kinds`, `live`
     with ≤ 30 Hz `CoalescingDetachedLive` + 10k-delta throughput test, `runtime` +
     `native_session`/`native_plugins_session` + `shutdown_attached`, `control` `silk.*`
     namespace over `Arc<SilkRuntime>` actors, optional `gpui` feature with cached
     `HostSilkBackend` + `register_extensions` for all 3 bodies, 6 `x-silk.*` controls,
     and 2 docks). Headless `weave-silk` links **0** GPUI/Lace crates.
  3. **`weave-view` + `weave-gpui --features silk` (`2749070`):** `weave-view` stays
     Silk-free (`Local::with_session` + `Stale` view/relaunch events); `weave-gpui` adds
     opt-in `silk = ["dep:weave-silk", "weave-silk/gpui"]` (`default_extensions`,
     `silk_client`, `SharedClient` avoiding render re-entrancy, `view.select`/`view.focus`,
     D79 `app.request_relaunch` banner, clean runtime shutdown on close, and
     `tests/silk_shell.rs`). Default `weave-gpui` links **0** `silk-*` crates.
- **M-S9d completed (2026-12-05, Silk `cb14cef` tagged `v0.2.0`, Weave `02eca5b` + `4968626` + `9ed35ea` + `d5e8765` + `dd55cf1`):**
  1. **Silk v7 cleanup & `v0.2.0` (`807a8a9` + `cb14cef`, tag `v0.2.0`):** Removed all temporary V6
     Silk porting scaffolding (`migrate/`, `reference/v6/`, `export_v6.py`, `fixtures/v6/`,
     `tests/v6_fixtures.rs`, `PARITY_EXCEPTIONS`, and `meta.supersedes` across all 38
     declarations; −33,191 lines). Kept `registry::LEGACY_V6_CLASSES` (all 40 legacy V6
     Silk classes mapped to their v7 `silk.*` replacement) + `is_legacy_v6_class` /
     `legacy_v6_replacement`, replaced V6 port/migration validators with
     `declaration::control_violations`, added 4 native `weave-document-1` v7 Silk fixtures
     (`fixtures/v7/{prompt_agent_chat,toolbox_role_agent,orchestrator_workers,classifier_kg_pipeline}.weave`
     + `tests/v7_fixtures.rs`), bumped Silk workspace to `0.2.0`, labelled all 26 action
     controls across 19 kinds + Markdown placeholders on `silk.worker`/`silk.role`, added
     `silk_gpui::layout` with exact derived dimensions and `ItemRows` column rules, and
     passed all Silk gates (`fmt`, `silk-onnx-serve`, `clippy --workspace --all-targets -D warnings`,
     1,241 tests across 75 suites, `cargo xtask pins --weave` ok).
  2. **Silk-scoped V6 guard (`02eca5b` + `4968626`):** Added Silk-agnostic
     `NodeFactory::reject_class` / `Catalog::reject_class` / `DocError::RejectedClass` /
     pre-flight `PersistError::UnsupportedLegacy` in `weave-core`; `weave-silk` pins Silk
     `v0.2.0` (`cb14cef`) and registers all 40 `LEGACY_V6_CLASSES` with explicit
     replacement + `weave-gpui --legacy` guidance. Non-Silk V6 graphs (`weave-stdlib`,
     `weave-numpy`, `weave-polars`, Veil) remain 100% compatible.
  3. **GPUI multi-window cache & layout polish (`9ed35ea` + `d5e8765` + `dd55cf1`):**
     Scoped `weave-silk`'s GPUI thread-local view/backend caches by `window_id` with
     change-detected control sync; added `preferred_height`/`preferred_width` to
     `weave-gpui-ext`, `ControlMeasure` + `BodyExtent` + capped port-label width floor in
     `weave-view`, exact height/clipping for extension rows & bodies and an always-visible
     bordered Markdown textbox with grey placeholder in `weave-gpui`, and synced
     `weave-silk` directly to `silk_gpui::layout`. All 38 Silk kinds pass enclosure &
     non-overlap geometry tests; all 4 native v7 fixtures open, draw every Form R body &
     Form C control with 0 `:opaque` fallback rows, save, and reopen cleanly (76
     `weave-gpui --features silk` tests, 54 `weave-silk --features gpui` tests, 8
     `weave-provider --test function` WASM tests, default `weave-gpui` 0 Silk crates,
     headless `weave-silk` 0 GPUI/Lace crates, `cargo xtask pins --weave` ok).
- **Pre-Phase-6 cutover items (decided 2026-12-05, target `Silk v0.2.1` before `main` fast-forward):**
  1. **Drop `silk.knowledge_graph` `executable` port/control:** Remove the per-node `executable`
     port and control from `declarations/silk.knowledge_graph.json`, remove `EXECUTABLE_HANDOVER`
     from `kinds/knowledge_graph.rs`, and strip `"executable": ""` from
     `fixtures/v7/classifier_kg_pipeline.weave`. All three lanes (A/B/C) continue using
     `OkfDaemonManager`'s process-level `SILK_OKF` / sidecar / `PATH` discovery.
  2. **Prune per-window cached Silk GPUI views (`weave-silk/src/gpui.rs`):** Add
     `prune_window(window_id)` across all 13 `thread_local!` caches and invoke it on
     `WeaveWindow` close on the UI thread, freeing closed windows' `Entity` handles,
     `Reads`/`ToolCatalogView` snapshots, and `HostSilkBackend` (`Rc<dyn ExtensionHost>`)
     references. Implementation guards:
     - Take a typed `WindowId` / `u64` and format `format!("{id}.")` with the trailing dot
       inside `prune_window` so window `1` never evicts `10`/`11`/`12`.
     - Run on the UI thread via GPUI window close/release lifecycle so thread-local storage
       matches.
     - Drain matching entries out of each `RefCell` into a local `Vec` and drop that `Vec`
       *after* the `borrow_mut()` scope ends so synchronous `Drop` impls can never trigger a
       re-entrant `BorrowMutError`.
  3. **Wire `TranscriptLedger` on `silk.agent`:** Enable by default when a sandbox root is
     wired, with an explicit opt-out toggle on the node; unwired/scratch nodes remain pure
     in-memory. Create `.silk/` lazily on first turn/write (not on node instantiation) and
     document/add `.silk/` to workspace `.gitignore` guidance so repos don't accidentally
     commit `transcript.macrame` files.
  4. **Wave 2 — In-process `gossamer-web 0.14` web tools (`silk-tools/src/web.rs`, R7):**
     Once Wave 1 (#1, #2, #5) merges to `dev_rustify` and *before* tagging `v0.2.1`, wire
     the 6 Tier-1 web tools (`web_search`, `research_by_category`, `check_sources`,
     `inspect_html_page`, `extract_document`, `web_download`) directly against `gossamer-web`
     `0.14` with `External` (`web_download`: + `Mutating`) approval floors and verify
     `cargo xtask pins --weave` while the local submodule path is still active.

---

## 16. `silk-gpui`

Target ~4–5k lines (Python `widgets/` 3.7k + the Qt parts of `nodes/`). Pure `gpui-kit` +
`lace-gpui`/`lace-widgets`. **Every control is its Lace counterpart** (the GPUI widget
mapping rule): no hand-drawn inputs, buttons, trees or tables.

### 16.1 `SilkUiBackend`

```rust
pub trait SilkUiBackend: 'static {
    fn run_action(&self, uid: &str, action: RunAction, cx: &mut App) -> Result<(), UiError>;  // queue/steer/interrupt/soft/force/clear
    fn queue(&self, uid: &str, cx: &App) -> Vec<PendingItem>;
    fn decisions(&self, cx: &App) -> Vec<DecisionRequest>;
    fn answer(&self, id: DecisionId, d: Decision, cx: &mut App) -> Result<(), UiError>;
    fn grants(&self, cx: &App) -> Vec<GrantRow>;  fn revoke(&self, id: GrantId, cx: &mut App);
    fn pins(&self, cx: &App) -> Vec<PinRow>;
    fn tool_catalog(&self, uid: &str, cx: &App) -> ToolCatalogView;  // for ToolTree
    fn hook_catalog(&self, cx: &App) -> Vec<HookCatalogEntry>;
    fn subscribe(&self, cx: &mut App, f: Box<dyn Fn(&mut App)>) -> Subscription;  // repaint on change
}
```

Weave's `weave-silk` implements it over `ExtensionHost::call_control("silk.*", …)`. A
`FakeBackend` drives `silk-gpui`'s own view tests, using GPUI's `TestAppContext` as Weave's
`tests/shell.rs` does.

### 16.2 Views

| View | Registered as | Python source | Contents (all Lace widgets) |
|---|---|---|---|
| `AgentBodyView` | `BodyRenderer` for `silk.agent`, `silk.orchestrator` (BelowForm) | `nodes/agent.py` (Qt half) | streamed chat (Markdown widget, mordant), `RunQueueView`, `DecisionStrip`, `StopEscalation`, token/cost badge, outcome banner (`RoundsExhausted` → *Continue*) |
| `RunQueueView` | inside AgentBodyView | `widgets/run_queue.py` | list of pending items (mode badge, remove, change mode), worker tree for orchestrators (steer/stop each) |
| `DecisionStrip` | inside AgentBodyView | `widgets/decision_strip.py` | tool, args preview, reason, chain label; **Deny / Allow once / Allow this run / Always allow**; keyboard 1–4 |
| `StopEscalation` | inside AgentBodyView | (agent.py stop button) | one button: first press = soft stop, second press within 3 s or while still running = force stop; the label says which |
| `PromptComposer` | `BodyRenderer` for `silk.prompt` (full body) | `nodes/prompt.py` | multi-line input (code-editor-free TextArea), mode segmented control Send/Queue/Steer/Interrupt, Stop, Clear; Enter = mode, Shift+Enter = newline; history ↑/↓ |
| `ToolTree` | `ControlRenderer` `x-silk.tool_tree` | `widgets/tool_tree.py` (650) | Lace checkable Tree grouped by `tool_groups`, search, floor badges, MCP servers as subtrees |
| `HookPopover` | `ControlRenderer` `x-silk.hooks` | `widgets/hook_select.py` | list + per-hook form generated from the hook's JSON Schema |
| `PresetBar` | `ControlRenderer` `x-silk.preset` | `widgets/preset_bar.py` | Choice + Save / Rename / Delete |
| `ToolchainList` | `ControlRenderer` `x-silk.toolchains` | `widgets/toolchain_list.py` | editable Table + probe status column |
| `BandsTable` | `ControlRenderer` `x-silk.bands` | `widgets/bands_table.py` | editable Table |
| `ModelPicker` | `ControlRenderer` `x-silk.model_picker` | `nodes/model_picker.py` | searchable list, context/price columns |
| `DecisionInboxDock` | `DockExtension` `silk.decision_inbox` | `widgets/decision_inbox.py` (D59) | every open decision across graphs; click = focus the node; same four actions |
| `GrantManagerDock` | `DockExtension` `silk.grant_manager` | `widgets/grant_manager.py` | grants (revoke), pins (view hash, revoke), node-dev promotions (human-only *Promote to native*) |
| `NodeWhitelist` | dialog from the ToolBox node | `widgets/node_whitelist.py` (D71) | checkable Tree of placeable kinds for graph authoring |
| `AgentAccessMenu` | context-menu contribution | `widgets/agent_access_menu.py` | "Let agents read/write this node" etc. |

Drop: `widgets/config_dialog.py`, `split_form.py`, `group_config.py` (Qt layout helpers;
Weave's form and group dialog cover them).

**Design choices to report** (per standing rule): the StopEscalation double-press, the
Prompt keyboard mapping, keyboard 1–4 on the DecisionStrip, and the Inbox click-to-focus.
These match the Python behaviour where it exists; StopEscalation's 3-second window is new.

---

## 17. Weave side

### 17.1 `crates/weave-silk` (Weave repository)

~600–900 lines (the master plan's "~300" is low once `SilkUiBackend` and the control
namespace are counted):

1. `kinds.rs`: for every `silk-nodes` kind, wrap the `SilkKernel` in a `weave_core::Kernel`,
   parse its declaration with `Declaration`, register it in the `Catalog` (with `supersedes`).
2. `live.rs`: `LiveSink` over `Context`.
3. `control.rs`: `register_namespace("silk", …)` with:

| Method | Params | Result |
|---|---|---|
| `silk.run_action` | `{uid, action: queue\|steer\|interrupt\|soft_stop\|force_stop\|clear, message?, item_id?, mode?}` | `{pending: [...]}` |
| `silk.queue` | `{uid}` | `{pending, children}` |
| `silk.decisions.list` | `{}` | `[DecisionRequest]` |
| `silk.decisions.answer` | `{request_id, decision: deny\|allow_once\|allow_run\|allow_always, reason?, scope?}` | `{ok}` |
| `silk.grants.list` / `silk.grants.revoke` | | |
| `silk.pins.list` | | |
| `silk.stop_all` | `{force: bool}` | `{stopped: [uid]}` — every running agent (§6.4.1) |
| `silk.runtime.status` | `{}` | pools, sidecars, daemons, MCP sessions, ledgers |
| `silk.transcript.list` / `.rewind` / `.fork` / `.export` / `.purge` | `{uid, …}` | |
| `silk.catalog.tools` / `silk.catalog.hooks` | `{uid?}` | for ToolTree / HookPopover |

   All of them act on `Arc<SilkRuntime>`'s actors, never on the `Engine` mutex.
4. `gpui.rs` (feature `gpui`): implement `SilkUiBackend` over `ExtensionHost`; register
   `silk-gpui`'s body and control renderers and docks in the `ExtensionRegistry`.
5. `runtime.rs`: create `SilkRuntime` with Weave's tokio handle and an in-memory
   `WeaveControlClient`; shut it down on window close.

Feature gate: `weave-gpui --features silk` (on by default in release builds),
`weave-control --features silk`. Without the feature, `x-silk.*` controls and `silk.*` kinds
fall back to opaque rows and ghost nodes (already built in M3b), and their state is kept on
save.

### 17.2 Live effects: what is already there and what remains

`Context::{display, stream, progress}` and `LiveFrame` exist. Remaining work for Silk:

- **Throughput**: a streaming agent can produce 50–200 deltas/s. `weave-silk` coalesces to
  ≤ 30 Hz per node before calling `ctx.stream`. A test streams 10k deltas and checks that
  the UI frame count is bounded and the final text is exact.
- **`on_stream` downstream**: ChatDisplay and HookMonitor read `events` *while the Agent is
  running*. Confirm that `Flight` forwards `Stream` frames to downstream nodes mid-run
  (master plan §4.2 item 1). If it only updates displays, that piece is a Weave Phase 1
  leftover and must be finished before Phase 5.

### 17.3 New seams and control methods Weave needs

**Detached runs** (in `weave-core` + `weave-control`, needed before M-S9b; see §15.3):

- `KernelOutput::Detached { token }`: the kernel started work elsewhere and returns now.
- `NodeState::Running { detached: true }`, shown on the node like a normal busy state.
- `LiveEffect::Complete { outputs, pulses, state }` on the existing live channel; `Flight`
  applies it like a finished job, checked against the node's `run_gen`, so a stale
  completion (the node was re-run since) is dropped.
- `Flight::collect` and the blocking evaluations skip detached nodes, unless the node asked
  for is downstream of one (then it waits, with a timeout and a clear message).
- Upstream edits mark a detached node *inputs changed* instead of cancelling it.
- A cancel hook (`Kernel::cancel_detached`) so Disable, Delete and window close can stop it.

**Control methods:**

- `app.request_relaunch { reason }`: the shell shows a banner ("An agent asks to restart
  Weave to load X — Restart / Not now"). Never automatic (D79).
- `view.select { uids }` and `view.focus { uid }`: for "show me", the DecisionInbox, and
  graph authoring.
- `node.state { uid }`: busy, error or done, for agents waiting on their own evaluations.
- An `origin` field on `graph.apply`, shown in the undo menu ("Undo Agent: place node").

### 17.4 `--legacy` stays until Phase 5 is signed off

The `--legacy` mode keeps working for anyone with Python Silk graphs, until the Phase 5
gate passes on the user's own V6 graphs (§20).

---

## 18. V6 migration → v7 Silk Cut Policy (Amended 2026-12-04)

**Policy amendment (2026-12-04):** Rust Silk makes a clean **v7 break** for Silk graphs (while `weave-stdlib`, `weave-numpy`, `weave-polars`, and Veil retain full V6 compatibility). During M-S9a/M-S9b, V6 fixtures, `supersedes`, and `silk-nodes/src/migrate/*.rs` remain active strictly as a **temporary porting checklist** so no node control or behaviour is overlooked. Once all 38 Silk kinds are built and verified in GPUI (post-M-S9b/c), a dedicated **v7 Silk cleanup pass** adds a Silk-scoped version guard that cleanly rejects V6 Silk nodes/graphs with an explicit message, removes `src/migrate/*.rs`, the exported Python references, `tests/v6_fixtures.rs`, and `PARITY_EXCEPTIONS`, and replaces them with compact Rust-native v7 Silk integration fixtures.

While the temporary V6 porting harness is active through M-S9b:
- **Node class → kind**: through `supersedes` (§15.1). The two deprecated ONNX classes map
  to `silk.onnx_loader` with `role` set by `migrate_state`.
- **Saved state** (`state` in the V6 file: `widget_data`, `node_state`, kind-specific keys
  such as `silk_agent.history` or `seen_tools`): each kind's `migrate_state(version, s)`
  maps V6 `widget_data` names to declaration control names. A table per kind sits in
  `silk-nodes/src/migrate/<kind>.rs`, with a test per kind over a fixture.
- **Port types**: `declaration::port_violations` accepts the two v7 narrowings
  (`dict` → `events`, `model_handle` → `embedder_model`) plus `gguf_model` → `model_handle`.
- **Ledger files**: Python-written `tasks.macrame` and `history.macrame` open as they are
  (§7.2). Python `.silk/tasks.db` (SQLite store) is converted once with
  `silk-cli migrate tasks` (R5).
- **Secrets**: unchanged (`~/.weave/silk/secrets.json`, names in graphs).
- **Fixtures**: `fixtures/v6/` holds the scrubbed V6 sessions and per-kind fixtures until
  replaced by v7 fixtures in the cleanup pass.

---

## 19. Testing strategy

### 19.1 Invariant tests first (Phase 3, week 1)

| Invariant | Test |
|---|---|
| I1 one result per call | property test: random batches (unknown, denied, invalid, slow, panicking, cancelled, sequential) → `len(results) == len(calls)`, same order, same shape |
| I2 `after_run` exactly once | every exit path (final, stop soft/force, usage limit, stream error, rounds exhausted, output invalid, drop of the stream mid-way, panic in a hook) |
| I3 the loop never executes tools | `FakeTools` counts calls; the loop has no tool code path (a compile-time structure check: the loop only holds `dyn ToolRegistry`) |
| I4 denied = invisible + refused | schemas exclude it; a hallucinated call to it is refused with `role_denied` |
| I5 reads never mutate | ledger rev unchanged after every read op; `plan.summary` only on a rev change |
| I9 whole-round compaction | fuzz histories; the cut never separates a call from its result |
| I11 prefix guard | a mid-run tool load emits `prefix.changed` |
| I12 node iff turn boundary | a review checklist item (no node may block mid-compute on a human) |
| G13 | `RoundsExhausted` is an outcome, and the Agent node shows it |
| G17 | the slot is free after *Clear context* |
| G18/G19 | parallel delegation with overlapping files → no lost writes |
| G22 | a configured binding keeps the run-level hook half |

### 19.2 Porting Python's 96 test files

Each Python test file maps to a Rust test module; the mapping is a checklist in
`Silk/docs/TEST_PORT.md`, generated from `tests/` file names. Tests that only check
Qt layout are dropped; tests that check behaviour through Qt are rewritten against
`silk-gpui` with `FakeBackend`.

### 19.3 Recorded-transcript parity

A script under `--legacy` runs a set of scripted sessions against Python Silk with a
deterministic fake model (`OpenAIClientMock` with scripted replies) and records the
**event streams** (types, order, tool calls, results, outcomes). The same scripts run
against Rust Silk with `FakeEngine`. The streams must match after normalizing timestamps
and ids. That gives ~40 scenarios: plain answer, tool round, parallel tools, sequential
tools, denial, validation retry, reflection, usage limits of each kind, compaction by
pressure and by overflow, steer, interrupt, soft and force stop, approval
allow/deny/timeout, sign-off park, delegation (depth 1 and 2), relay decision, fallback model
switch.

### 19.4 Contract tests across the two repositories

- `weave-silk` parses every Silk declaration and checks the vendored schema hash.
- `weave:fn` WIT hash in both repositories.
- `WeaveControlClient` ↔ `weave-control`: Weave's CI runs Silk's client test suite against
  a real in-memory session (Silk publishes the test as `silk-tools/tests/control_contract.rs`,
  which Weave runs via a dev-dependency on the Silk tag).

### 19.5 Sandbox escape suite

Symlink, junction and hardlink escapes; `..` after canonicalization; Windows device names,
ADS and 8.3 names; TOCTOU symlink swap between check and open; a WASM component trying to
open a Blocked subpath, read env vars, open a socket, exceed 64 MiB, loop forever; a
toolchain child trying to read a secret env var. Every case must be refused with a
model-visible error.

### 19.6 Integration (Phase 4) and UI (Phase 5)

- Phase 4: real `llama-server` with a tiny GGUF (`stories15M` or similar) for chat,
  embeddings, rerank, tokenize; `silk-onnx-serve` with a small embroider model and a PDF
  fixture; `okf serve` + `okf` CLI on one DB at the same time; an MCP server (the reference
  `everything` server over stdio, and an HTTP one). These run in a separate CI job
  (`--features integration`), because they download models.
- Phase 5: `silk-gpui` view tests (as Weave's `tests/shell.rs`): stream into the body,
  answer a decision from the strip and from the dock, queue/steer/interrupt from the
  composer, revoke a grant; plus a live by-eye pass (the master plan's sign-off item).

### 19.7 Targeted runs

As in Weave: run the affected crate's tests (`cargo test -p silk-core`), not the whole
workspace, during development. The full workspace and the integration job run in CI.

---

## 20. Milestones and gates

Durations assume one developer with agent help, working in the order shown. Items in the
same row group can run in parallel sessions because they touch different crates.

### Phase 3 — Silk core, ledgers, sandbox, tools, ACP (3–4 weeks → realistically 5)

| M | Content | Gate |
|---|---|---|
| **M-S0** (2 d) | Workspace, `silk-wire`, CI, `deny.toml`, pin xtask, vendored WIT and schema; `deny.toml` bans a second SQLite (R5); okfgraph `client` feature (R4, shipped in 0.17.0); **check how `Flight` handles long jobs (§15.3)** | `cargo deny` passes; pins match Weave; the Weave seam for detached runs is specified |
| **M-S1** (1.5 w) | `silk-core`: traits, loop, `RunOutcome`, RunControl, decisions, hooks, limits, reflection, validation, compaction, prefix guard, ToolBox/ToolSet/Role/capabilities; `FakeEngine`/`FakeTools` | §19.1 invariant suite green; 20 of the 40 parity scenarios |
| **M-S2** (1 w) ∥ M-S3 | `silk-ledger`: registry, TaskLedger, HistoryLedger, recall, CostLedger, EventSink, SpillStore, TranscriptLedger (append, build, rewind, fork) | opens Python-written ledgers; **8-thread stress** test; `build_context == history` property |
| **M-S3** (1 w) ∥ M-S2 | `silk-sandbox` + Tier 1 file/search/plan/context tools + toolchain engine + WASM ToolLoader | sandbox escape suite green; a `weave:fn` component runs as a tool and as a Weave node |
| **M-S4** (0.5 w) | `WeaveControlClient`, graph-authoring and suite tools, node-dev tools over `weave-dev` | contract test against a real `weave-control` session |
| **M-S5** (0.5 w) | `silk-acp` + `silk-cli run` / `acp` | Zed (or the ACP reference client) runs a session, a permission prompt, a cancel and a `session/load` replay |

**M-S0 status (2026-11-29).** Done on Silk `dev_rustify`:
- the Cargo workspace next to the Python package, with `rustfmt.toml` copied from Weave;
- `silk-wire`: the 22 port types and their colours, ids, the 24 event types and the flat wire
  envelope, `Outcome`, `AgentMessage`, `ToolCall`/`ToolResult`; tests check the vocabulary
  against `stream_events.py` and `silk_ports.py`;
- `contracts/` with byte copies of `weave-fn 1.0` and `weave-declaration 1.0-draft`, each
  held to its SHA-256, and compared with Weave's files when a Weave checkout is next door;
- `deny.toml` bans `ort`, `lbug`, `pyo3`, `rusqlite` and `libsqlite3-sys` (R5);
- `cargo xtask pins` checks the same bans and the shared pins against Weave's lock;
- CI in `.github/workflows/rust.yml`;
- the okfgraph request is written down in `OKFGRAPH_INTEGRATION_PLAN.md`.

On Weave's side, `weave-contracts` gained the `weave-declaration 1.0-draft` schema, and a
`weave-stdlib` test holds the schema to `weave_core::declaration`.

There is no `rust-toolchain.toml`, because Weave has none to match.

**M-S1 status (2026-11-29).** Gate met on Silk `dev_rustify` (Silk ebfc317):
- `silk-core`: the `AgentEngine` and `ToolRegistry` traits, `AgentLoop` with `RunOutcome`,
  `RunControl`, the `DecisionScope` (D36: no answerer means deny), 16 hooks (G22 binding),
  `UsageLimits` (nested, with refunds), reflection, output validation, compaction (Python's
  policy; file lists, the ingest round and the spill archive are not ported yet), the prefix
  guard, model-error classes with retry and fallback, `ToolBox`/`ToolSet`/`RoleSpec`/capabilities;
  `fake::FakeEngine` and `fake::FakeTools`;
- `silk-wire` gained the typed `StreamEvent`;
- `tests/invariants.rs`: 26 tests for I1 (a property test over 300 random ToolBox batches,
  plus a broken registry), I2 on 10 exit paths, I3, I4, I9 (fuzzed cuts plus a loop
  compaction), I11, G13, G22, D35/D36 and the event order;
- `tests/parity.rs`: **22 scenarios** recorded from Python's `AgentLoop` by
  `tests/parity/record.py` match, after normalising ids, timings and the events and fields only
  Rust adds. These are not yet covered: compaction, interrupt, force stop, approval, sign-off,
  delegation, relay and fallback.

Deliberate differences from Python: `run.result` also closes a run that ended on a model error
or invalid output; an output-validation retry spends a round; the loop emits `model.request`,
`model.response`, `tool.denied` and `run.finished`; `usage_limit` carries the cap and usage
figures; input tokens count toward a whole-run cap, as the cap's docstring says (Python's
engines never record them).

**M-S2 status (2026-11-29).** Gate met on Silk `dev_rustify` (not yet committed):
- `silk-ledger` on `macrame-db` 0.22, the crate Python's `macrame` binds, so the files are the
  same: the `LedgerRegistry` (one shared handle per file, kind and schema stamps, `InUse` on a
  shared close), `TaskLedger` (every op with Python's error strings; read, check and assert
  under one per-file decision lock), `HistoryLedger` with keyword recall, `CostLedger`, the
  run `EventSink` with redaction, the `SpillWriter` with its sweep, and `TranscriptLedger`
  (append with blobs over 4 KiB, build_context, compact, rewind, fork, redact);
- `tests/python.rs`: ledgers written by Python Silk (`tests/python/record.py`) open in Rust
  with the same plan (now and as of a checkpoint), log, run, turns, compactions, traversals,
  recall and spend, and Rust keeps writing them. The ignored test writes ledgers the other
  way; Python reads them and adds to them;
- `tests/stress.rs`: 8 threads on one file: one winner of a contested claim, 40 concurrent
  adds with unique ids and a contiguous log, 8 runs in one history;
- `tests/transcript.rs`: the `build_context == history` property over random append,
  compact, rewind and fork sequences, with as-of checkpoints.

Deliberate differences from §7, all to stay readable by Python: the cost ledger stays
Python's `~/.weave/silk/spend.jsonl`, not `cost:` concepts; the event sink keeps Python's
retention (50 runs, 20 000 lines a file) and names files in UTC; spills keep Python's flat
`.silk/spill/<stamp>-<slug>-NN[-label].md`; the task file is `ledger.macrame`. Recall is the
keyword arm only (the vector arm is Phase 4). A compaction is an entry on the path (T11 §5.2;
§5.4 contradicts it). Redact cannot drop the blob, since `macrame` has no blob delete.
`export_detached` and `purge` are not ported.

**M-S3 status (2026-11-29).** Gate met on Silk `dev_rustify` (not yet committed):
- `silk-sandbox` has these parts:
  - grants and rules (blocked, read, read+write; the narrowest rule wins);
  - `resolve` with Python's error strings and a Windows spelling check that refuses devices,
    alternate data streams, trailing dots or spaces, and verbatim and UNC paths;
  - handle-checked opens: every opened file or directory must have the final path that was
    checked (`GetFinalPathNameByHandleW`, `/proc/self/fd`), and a file with a second hard link
    is refused. This closes the gap between the check and the open;
  - atomic writes;
  - `PathLocks`: per-path write locks, plus an exclusive root gate for tools that write files;
  - `PinStore`, which reads and writes Python's `suite_pins.json`;
  - scrubbed child processes: an allow-listed environment with secret-shaped names dropped,
    killed as a tree through a Job Object or process group, with output caps;
  - `reach`: the sandbox as uniform WASI preopens;
- `tests/escape.rs` covers 11 escapes, all refused:
  - `..` paths and absolute paths;
  - case variants of a blocked directory;
  - Windows spellings;
  - an 8.3 name of a blocked directory;
  - junctions out of the root and into a blocked directory;
  - a symlink (skipped without the privilege);
  - a hard link to an outside file;
  - a directory swapped for a junction between check and open, for both reads and writes;
  - a parent directory made through a junction;
  - a child process that should see no secrets;
- `silk-tools` has the tools themselves:
  - the 16 file tools and `ripgrep_search`, built on ripgrep's own crates (`ignore`,
    `grep-searcher`) and in-process, so `engine_available` is always true;
  - the 9 plan tools, `compact_context` and `recall`;
  - the toolchain engine, with Python's spec packs, `_2` names, `Floor::Process` and a force
    stop that kills the tree;
  - the WASM ToolLoader;
- the ToolLoader works like this:
  - it loads only a component a person pinned. The bytes it checks against the pin are the
    bytes it compiles, read once;
  - `approve` is the approval surface's call, and no tool makes it;
  - each call gets a fresh store with no environment, no network (sockets and name lookup off),
    only the sandbox's directories, 64 MiB of memory and a time budget. A force stop ends the
    call;
- `tests/wasm.rs` builds `fixtures/fn-guest` (wasm32-wasip2, offline, with its own lock) and
  runs it as tools;
- the Weave half of the gate: Weave's `weave-provider/tests/function.rs` gained
  `silks_tool_component_runs_as_a_weave_node`, which builds the same fixture against Weave's
  copy of the contract and runs it through the `WasmFunctionNode`;
- Silk's lock is pinned to Weave's wasmtime 49.0.3 (`cargo xtask pins` ok).

Deliberate differences:
- The sandbox has no "disabled" switch (D18).
- `Floor::Load` is always asked about and never granted.
- Walks never follow links. A child that is a link is listed only if its target is visible.
- Moving or deleting a directory needs every rule beneath it to be writable.
- `move_file` needs a writable source.
- `edit_file` keeps CRLF line endings.
- Paths shown to the model use forward slashes.
- Recall merges hits across roots by ascending BM25.
- A toolchain child gets the scrubbed environment plus the toolchain's own variables. Python
  gave it all of `os.environ`.
- A directory with a narrower rule inside it is split into its uniform child directories as
  preopens, so files directly in it are not visible to a component.
- A function is `ReadOnly` only when it declares no side effects and every preopen is
  read-only.

**M-S4 status (2026-11-29).** Gate met on Silk `dev_rustify` (`c655506`):
- `silk-tools::weave` is the `WeaveControlClient`:
  - JSON-RPC over a spawned child's stdio, TCP, or an in-memory closure for tests;
  - the handshake asks for revision 1.0, and `has` reads the methods the server lists;
  - an edit runs inside a `history.begin`/`history.end` macro when the server offers one;
- `silk-tools::graph` holds the ten graph-authoring tools. They port `graph_author.py`,
  `control_seam.py` and `tools/graph_authoring.py`, with Python's texts:
  - the placement whitelist, which starts empty and only narrows;
  - access levels, settability (value settings only), strict coercion;
  - the self-modification walk that protects the agent node's whole upstream;
- `silk-tools::suites` holds `list_suites`, `load_suite`, `reload_suite` and
  `request_relaunch`. A load pins the set on success;
- `silk-tools::node_dev` holds the ten `node_dev_*` tools over the `weave-dev` CLI. They cover
  declare, reference, scaffold, write, build, prove (check plus conform), load, bench, promote
  and status. A kind is loaded only after a proven build, and promote moves it out of the
  scratch set;
- `tests/control_contract.rs` runs against a real `weave-dev serve --headless` session and
  skips when `weave-dev` is not built. It covers:
  - an agent that builds, evaluates and reads a graph, undoes two edits, removes its own
    node, and is refused when it removes the user's;
  - the whitelist, access and settability rules against Weave's real rows, and the refusal
    to wire into or evaluate the agent node and its upstream;
  - the suite tools listing and refusing;
  - node-dev end to end: declare, a stub build, the unproven refusal, a broken build's
    compiler errors, a real build, prove, load, place the new kind and compute with it, a
    reload in place, bench, promote, and load the promoted set;
- `tests/graph_policy.rs` covers the rules without a Weave.

Deliberate differences:
- Agent edits are labelled by their history macro ("Agent: place K"), not by an `origin`
  field, which weave-control does not have.
- Access comes only from the run's `RunScope`. Control has no per-node marks.
- `disconnect_ports` and `remove_node` are `Mutating`, so they are asked about under the
  standard ask policy, not always.
- Node-dev builds WASM only. A declaration's examples, checked by `weave-dev conform`, are the
  oracle; there is no Python reference implementation.
- §9.7's `weave-dev reference`, `new` and `test` do not exist. The tools use `scaffold`,
  `check` plus `conform`, and `bench`.
- Scratch kinds are components of one `scratch_wasm` set, rewritten on each change.
- The relaunch queue lives in Silk. It is forwarded to `app.request_relaunch` when Weave
  offers that method, which it does not yet.
- `weave-dev scaffold` writes a `\\?\` SDK path that cargo cannot parse; Silk strips the
  prefix before passing the path.

**M-S5 status (2026-11-29).** Gate met on Silk `dev_rustify` (`012af3d`):
- `silk-acp` serves ACP v1 on `agent-client-protocol` 5.6.1 (pinned exactly):
  - `initialize` offers `loadSession` and text and resource-link prompts;
  - `session/new` opens a transcript conversation in `<cwd>/.silk/transcript.macrame`, and
    gives the run the file tools and `ripgrep_search` over a sandbox of `cwd` (read/write,
    with `.silk` blocked);
  - `session/prompt` is one `AgentLoop` run. Deltas become `agent_message_chunk`, a tool call
    becomes `tool_call`, and its result a `tool_call_update` that carries a diff for a file
    write (read through the sandbox before and after);
  - permissions go to the client as `session/request_permission` with the options
    `allow_once`, `allow_run`, `allow_always` and `reject`. No answer, a cancel or an error is
    a deny (D36). "Always" grants last as long as the process;
  - `session/cancel` is a force stop, and the prompt ends `cancelled`. The partial answer
    stays in the history and the transcript;
  - `session/load` replays `build_context` as updates, and the run goes on from it;
- `bins/silk-cli`:
  - `silk-cli acp` serves ACP on stdio;
  - `silk-cli run` streams one run to the terminal and asks approvals there. Ctrl+C once is a
    soft stop, twice a force stop;
- `tests/acp.rs` drives the real `silk-cli acp` process with the SDK's own client. It covers
  a permission prompt answered allow once, the diff, a cancel mid-answer, and a second process
  that loads the session, checks the replay, runs on from it with a permission rejected, and
  is refused an unknown session.

Deliberate differences:
- There is no model client yet (M-S6). Both commands take `--script`, a JSON file of answers
  for silk-core's `FakeEngine`, and refuse to start without one.
- `silk-acp` sits on silk-core, silk-ledger, silk-sandbox and silk-tools directly;
  `silk-runtime` comes later.
- The gate is the ACP reference client. A by-eye pass in Zed waits for a real model.
- Not served yet:
  - `fs/*` and `terminal/*` through the client;
  - MCP servers from `session/new`, which are ignored (M-S8);
  - images, since there is no vision model;
  - `plan` updates, since no plan tools are in an ACP session;
  - `~/.weave/silk/acp.toml`: flags only for now.
- `silk-core`'s `DecisionRequest` gained `call_id`, because an ACP permission request names
  the call it is about.
- A session's history is written to the transcript when each run ends. ACP runs have no
  compactor yet, so the history only grows.

**Parity status (2026-11-29).** 42 of 42 recorded scenarios match (`silk-core/tests/parity`),
and the test's gate is now 40. The 20 new scenarios cover:
- force and soft stops before the first request;
- interrupt, steer plus interrupt merged into one turn, and a queued message;
- fallback models: on a terminal error, after exhausted retries, mid tool run, at the end of
  the chain, and not after deltas;
- streams that fail mid-answer, report an error, are truncated, or finish on `length` with
  no compactor;
- an overflow with no compactor, and an unpriceable cost cap;
- compaction (the real compactor on both sides, with a scripted summary) by pressure, by an
  overflow, and by an early `length` finish, plus the once-per-run overflow rule.

Fixed on the way, so that Rust sends the model what Python sends:
- Tool-result turns and the compaction transcript use Python's `json.dumps` output
  (`calling::py_dumps`). The transcript is ASCII-escaped, as Python's is.
- A custom summarizer's request is counted in `prefill_tokens` as Python counts it.

One deliberate difference, recorded on its scenario: a force stop that is already standing
when an answer ends gives `stopped`. Python reports the cut answer as `completed`, which G13
rules out.

Not in the suite, unlike §19.3's list:
- Approval allow, deny and timeout happen inside the toolbox. Python's loop sees only the
  results, so the loop streams cannot show them. silk-core's invariant tests cover them
  (`d36_allow_deny_and_timeout`, new).
- Sign-off park has no counterpart in Python's `AgentLoop`.
- Delegation and relay need the multi-agent layer (§6.11), which is not ported yet. Their
  scenarios come with it.

**Phase 3 done when** (master plan, plus): `cargo test` in Silk passes the unit, property,
8-thread `macrame` stress, sandbox escape and `silk-cli acp` replay suites with zero Python,
**and** 40/40 parity scenarios match, **and** the R4 decision is recorded.

### Phase 4 — models, sidecars, OKF, MCP (2–3 weeks)

| M | Content | Gate |
|---|---|---|
| **M-S6** (1 w) | `silk-models`: four HTTP clients, error classification, `gguf_meta`, `LlamaPoolManager` (Job Objects, D47, recovery), HF cache and download, catalog, fallback, pricing, classifier chain, ensemble | real `llama-server`: chat, tools, embeddings, rerank (incl. Qwen3 logprob), tokenize, systemone; kill the server mid-stream → transient → retried |
| **M-S7** (0.5–1 w) ∥ M-S6 | `bins/silk-onnx-serve` | embed / rerank / vision / systemone / convert (PDF fixture); ORT not in `cargo tree` of any library crate |
| **M-S8** (0.5–1 w) | `silk-okf` (lanes A/B/C) + `silk-mcp` (stdio, HTTP, supervisor, aggregator, reach) + web tools via `gossamer-mcp` | `okf serve` + `okf` CLI on one DB concurrently; lane B `abs=0` parity; live MCP calls; `mcp-check` |

**Phase 4 done when**: the master plan's Phase 4 gate, plus G6 and G16 recovery tests.

### Phase 5 — nodes, GPUI, integration into Weave (2–3 weeks → realistically 3–4)

| M | Content | Gate |
|---|---|---|
| **M-S9a** (1 w) | `silk-nodes`: 28 declarative kinds + `SilkKernel` + migrations. Its prerequisite, `silk-runtime` (§4.1), is done (Silk `2878ccd`). **Done** (Silk `6e235da`; hardened in **M-S9a.1**, Silk `5b0d930`): canonical `ModelHandle`, `embedder_model` port #23, `events` sinks, Lane A `ensure_with`, `silk_okf::models` dedup, `--flash-attn on`, hardened `SilkCx::wait`, and all 40 standard widget controls converted to native kinds (`silk.ensemble` & `silk.inference_settings` reclassified Form C); `PENDING` = the 10 R/C classes (§15.4) | each kind loads its V6 fixture; validators; 562 tests green |
| **M-S9b** (1 w) | **Done** (Weave `ba40c37`, Silk `bef6450`): Weave §17.3 detached runs (`weave-core`/`weave-control`); `SilkKernel::shape()`, KG Lanes B/C, `/v1/convert` + HF download, `PoolStatus` `Serialize`, live ledger/MCP tests; all 7 Form C kinds + `x-silk.preset`/`x-silk.bands`; `crates/silk-gpui` §16 views, controls & docks (`FakeBackend`); detached-run/pulse seam + final 3 Form R kinds (`silk.agent`, `silk.orchestrator`, `silk.prompt`); `PENDING = &[]` (38/38 kinds, 40/40 V6 classes, 0 `widget_class`) | 205 Weave detached/engine/control tests green; 1,367 Silk workspace tests (incl. 26 `silk-gpui` view/control tests & 666 `silk-nodes` tests) green; `clippy --workspace -D warnings` & `xtask pins --weave` ok |
| **M-S9c** (0.5–1 w) | **Done** (Weave `2749070`): Weave §17.2/§17.3 seams (`Hooks::on_pulse`/`on_stream`, `Catalog` `supersedes`, `node.state`, `view.select`, `view.focus`, `app.request_relaunch`, `graph.apply` `origin`); `crates/weave-silk` (38 kinds, 23 types, 30 Hz `CoalescingDetachedLive`, `silk.*` control namespace, optional `gpui` feature with `HostSilkBackend` + `register_extensions`); `weave-view` (`Local::with_session`, Silk-free) + `weave-gpui --features silk` (D79 relaunch banner, `SharedClient`, clean shutdown, `tests/silk_shell.rs`) | Default `weave-gpui` (0 Silk crates) & headless `weave-silk` (0 GPUI crates) verified; 225 `weave-core`/`control`/`contracts` + 44 `weave-view` + 46 `weave-silk` (incl. 10k-delta throughput & `live_wiring`) + 65 plain `shell` + 65+5 `silk_shell` tests green; `cargo xtask pins --weave` ok |
| **M-S9d** (0.5 w) | **Done** (Silk `cb14cef` tagged **`v0.2.0`**, Weave `02eca5b` + `4968626` + `9ed35ea` + `d5e8765` + `dd55cf1`): Silk-scoped V6 guard (`weave-core` `NodeFactory::reject_class` / `PersistError::UnsupportedLegacy` + `weave-silk` registering all 40 `LEGACY_V6_CLASSES`), V6 Silk migrations/scaffolding removed (−33k lines), 4 native v7 Silk `.weave` fixtures + `tests/v7_fixtures.rs` + `tests/v7_guard.rs`, per-window Silk GPUI view cache & change-detected control sync, extension sizing/clipping + port-label width + always-visible Markdown textbox + `silk_gpui::layout` + all 26 action labels, Silk `v0.2.0` tagged & pinned in Weave | Silk `v0.2.0`: 1,241 tests (75 suites), `fmt`, `clippy -D warnings`, `xtask pins` ok; Weave: 0 Silk crates in default `weave-gpui`, 0 GPUI/Lace in headless `weave-silk`, 319 `core`/`control`/`contracts`/`view` + 5 `weave-gpui-ext` + 54 `weave-silk --features gpui` + 76 `weave-gpui --features silk` (`shell` + `silk_shell`, incl. all 38 Silk kinds enclosure/non-overlap, all 4 v7 fixtures open/draw/save/reopen, Markdown textbox, & V6 library intact) + 8 `weave-provider --test function` WASM tests green; live by-eye pass complete |

### After Phase 5

- **M-S10, new topologies & resource orchestration** (R1): `SubAgent`, `GraphInvoke`, `Map`,
  `VerifyGate`, `HumanGate`, `Debate`, `ContractNet`, `ModelRouter`,
  `OKFIngest`/`OKFQuery`/`OKFTools`, `Memory`, `ToolLoader` node, `AcpAgent` worker,
  continuable subagents, MCP resources and prompts, and **VRAM telemetry + optional
  `silk.vram_manager` node**:
  - Extend `silk.runtime.status` (`RuntimeStatus`) to report per-sidecar PID, active device
    (`cuda`/`vulkan`/`cpu`), loaded models, and resident/estimated VRAM across `llama-server`,
    `silk-onnx-serve`, and `okf serve`.
  - Keep loader GPU placement unchanged by default (no forced global CPU fallback); add
    optional per-loader policy hooks and a dedicated **`silk.vram_manager`** node into which
    loaders (`silk.gguf_loader`, `silk.onnx_loader`, `silk.embedder_loader`,
    `silk.reranker_loader`, `silk.classifier_loader`) can be wired to view live VRAM usage
    and explicitly decide what stays pinned on GPU, demotes to CPU, or unloads under
    pressure (executed via `SilkRuntime`).
- **Compiled Silk Targets (`M7.1` & `M7.2`, see [`docs/M7_COMPILER_PLAN.md`](M7_COMPILER_PLAN.md)):**
  - `M7.1` (`weave-dev compile --target exe --features silk --policy ...`): headless
    standalone Silk CLI executable linking `silk-runtime` + `silk-nodes` + `tokio`.
  - `M7.2` (`weave-dev compile --target app --features silk`): standalone canvas-free GPUI
    desktop `.exe` rendering mirrored surfaces plus full in-process Silk UI/runtime
    (`AgentBodyView`, `PromptComposer`, `DecisionStrip`, `RunQueueView`,
    `DecisionInboxDock`, `GrantManagerDock`, `macrame`, `gossamer-web`, MCP, WASM
    `ToolLoader`), with three boundaries: (1) local ML/DB sidecars (`llama-server`,
    `silk-onnx-serve`, `okf serve`) stay external (cloud-only graphs are a single `.exe`);
    (2) canvas-editing (`place_node`, `connect`) and `node_dev_*` tools are disabled/excluded;
    (3) statically linking Silk places the compiled executable under `AGPL-3.0-only`.
- **Pre-M8 carry-over polish:** Align `silk-onnx-serve` vision-partner `max_length` when
  both text and vision leases pin explicit lengths; wire `silk-cli run` / `acp` to live
  `SilkRuntime` model clients (`--model` / `acp.toml`); run 3-OS GitHub Actions CI
  (`windows`/`ubuntu`/`macos`) before M8 packaging.
- **Phase 6 cutover** (§7.1, **Silk `v0.2.1` git-tag cutover Done 2026-12-05**):
  1. **Done:** Tagged Python Silk `origin/main` (`c85f21e`) as **`v0.1-python-archive`** and
     pushed the tag.
  2. **Done:** Landed Wave 1 (`a062272`: KG `executable` drop + `silk.agent`/`silk.orchestrator`
     `TranscriptLedger`; Weave `340c1be`: borrow-safe `prune_window`), Wave 2 (`326e653`:
     6 in-process Tier-1 web tools on `gossamer-web 0.14`), review fixes (`3ca7c64`:
     `Sandbox::open_append` + `silk-gpui` `WeakEntity` subscription cycle fix proving
     closed-window `ExtensionHost` drops), updated `deny.toml` licenses (`bans ok, licenses ok,
     sources ok`), bumped Silk to **`0.2.1`** (`6f2813c`), and tagged **`v0.2.1`**.
  3. **Done:** Fast-forwarded `opticsWolf/Silk` `main` → `dev_rustify` (`6f2813c`, linear
     history, zero force-push) and pushed `main`, `dev_rustify`, `v0.1-python-archive`, and
     `v0.2.1`.
  4. **Done (git-tag switch):** Switched `crates/weave-silk/Cargo.toml` from local
     submodule path deps to `git = "https://github.com/opticsWolf/Silk", tag = "v0.2.1"`.
     In M9: drop the `--legacy` loading path completely (no legacy Qt Silk graphs require
     runtime support post-M9), migrate the 4 v7 fixture files & `fn-guest` out of the
     submodule, and remove `weave/plugins/silk`.

---

## 21. Risks

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| 1 | A second SQLite (rusqlite) enters the binary next to libsql (R5) | low | high (link failure or subtle corruption) | no `SqliteTaskStore`; `deny.toml` bans `rusqlite` in `silk-*` |
| 2 | okfgraph upstream split slips (R4) | **mitigated** | medium | the split shipped in okfgraph 0.17.0; `vendored-okf-meta` is not needed |
| 3 | Two `wasmtime` / `gpui-kit` / `tokio` versions in `weave-gpui.exe` | medium | medium (size, type mismatches across crates) | pin xtask in both CIs; bump in lockstep (use gitignored local `.cargo/config.toml` `[patch]` during local UI dev) |
| 4 | Streaming deltas flood `Flight` / the UI | medium | medium | coalescing at ≤ 30 Hz; throughput test |
| 5 | `Flight` does not forward `Stream` frames downstream mid-run | unknown | high for ChatDisplay / HookMonitor | check in M-S0; finish in Weave before M-S9c |
| 6 | Long agent runs hold Weave's compute threads and stall the graph | high if done the simple way | high | detached runs (§15.3, §17.3): an agent never holds an engine thread while it waits |
| 7 | `llama-server` CLI and API drift (b11361+) | high over time | medium | version check + `/props` capability probe + pinned M8 sidecar manifest (tag + SHA-256 per backend) |
| 8 | gossamer Rust port timeline | **mitigated** | low | shipped in-process via `gossamer-web 0.14` in Silk `v0.2.1` (R7) |
| 9 | ACP crate churn | medium | low | isolated in `silk-acp`; pin exactly |
| 10 | Parity gaps that hide in Qt code (behaviour inside `nodes/*.py`) | high | medium | read every node file for logic while writing its kind (Appendix B notes); parity scenarios |
| 11 | Windows path edge cases in the sandbox | medium | high (escape) | §19.5 suite runs on Windows CI |
| 12 | Scope creep from the master plan's new kinds | high | medium | R1: those are M-S10, outside the parity gate |
| 13 | Unshared GPU VRAM across `llama-server` & `silk-onnx-serve` | medium | medium (OOM) | per-sidecar VRAM telemetry in `silk.runtime.status` + optional per-loader policy & `silk.vram_manager` governor node |

---

## 22. Open questions

1. ~~R5 outcome~~ — decided: macrame only (R5).
2. ~~okfgraph 0.17 feature split~~ — decided 2026-11-29: upstream in OKFgraph first (R4).
3. ~~Fixtures~~ — decided and done (2026-12-02): `silk_test_v01.json`,
   `silk_test_v02.json` and their `README.md` are scrubbed (no secrets, no
   absolute paths) and live in `weave/plugins/silk/fixtures/v6/`.
4. ~~Agent kernel shape~~ — decided: detached runs (§15.3, §17.3); an upstream edit never
   cancels a run, it only marks the node *inputs changed* (decided 2026-11-29). Runs are
   cancelled only on purpose (§6.4.1).
5. ~~Default for the transcript ledger~~ — decided 2026-12-05: **on by default when a
   sandbox root is wired**, with an explicit opt-out toggle on `silk.agent`. Unwired/scratch
   nodes stay pure in-memory; `.silk/` is created lazily on first turn/write (not on node
   instantiation), and `.silk/` should be gitignored/documented so workspace repos don't
   accidentally commit `transcript.macrame`.
6. ~~Licence~~ — decided 2026-12-05: Rust Silk stays **`AGPL-3.0-only`**.
7. ~~Branch strategy in `opticsWolf/Silk`~~ — decided 2026-12-05: Rust Silk was built on
   `dev_rustify` (branched directly off Python `origin/main` `c85f21e`). At Phase 6 cutover:
   tag `c85f21e` as `v0.1-python-archive`, land the pre-cutover items (#1 `executable` drop,
   #2 `prune_window`, #5 `TranscriptLedger` wiring) and tag **`v0.2.1`**, fast-forward `main`
   → `dev_rustify` (no force-push), switch `weave-silk/Cargo.toml` to `tag = "v0.2.1"`, and
   remove the `weave/plugins/silk` submodule in M9.

---

<a id="appendix-a"></a>
## Appendix A — module-by-module port map (`functions/`)

Sizes are Python lines. *K* = keep (port as is), *C* = change, *D* = drop.

| Python module | Lines | Rust home | K/C/D | Notes |
|---|---:|---|---|---|
| `ledger.py` | 1474 | `silk-ledger::{registry, tasks, history}` | K | one handle per file (D62) |
| `node_dev.py` | 1216 | `silk-tools::node_dev` | C | drives `weave-dev`; WASM by default |
| `task_store.py` | 1214 | `silk-ledger::tasks` (macrame only) + `silk-cli migrate tasks` | C | SQLite store not ported (R5) |
| `mcp_toolset.py` | 1191 | `silk-mcp::{toolset, aggregator}` | K | |
| `hook_catalog.py` | 1178 | `silk-core::hooks::catalog` | K | schemas via schemars |
| `hooks.py` | 1159 | `silk-core::hooks` | K | 16 names |
| `capabilities.py` | 1116 | `silk-core::capabilities` | K | |
| `tool_box.py` | 1113 | `silk-core::toolbox` | K | I1, I4 |
| `agent_loop.py` | 1101 | `silk-core::agent_loop` | C | async stream, `RunOutcome` |
| `okf_graph.py` | 996 | `silk-okf` | C | client + daemon manager |
| `classifier.py` | 948 | `silk-models::classifier` | K | |
| `compaction.py` | 897 | `silk-core::compaction` | K | I9 |
| `model_pool.py` | 823 | `silk-models::llama_pool` | C | actor, Job Objects, recovery (G6) |
| `stream_events.py` | 819 | `silk-wire::events` | K | same type strings |
| `toolset.py` | 786 | `silk-core::toolset` | K | |
| `graph_author.py` | 679 | `silk-tools::graph_author` | C | over `WeaveControlClient` |
| `graph_engine.py` | 651 | `silk-models::graph_engine` | K | |
| `okf_wiring.py` | 648 | `silk-okf::lanes` | C | lanes A/B/C |
| `self_modify.py` | 610 | `silk-tools::self_modify` | K | D75–D80 |
| `usage_limits.py` | 589 | `silk-core::limits` | K | + cost (D88) |
| `mcp_session.py` | 563 | `silk-mcp::session` | C | rmcp, tokio |
| `orchestrator.py` | 549 | `silk-core::orchestrator` | K | |
| `approval.py` | 537 | `silk-core::approval` | K | |
| `hf_hub.py` | 474 | `silk-models::hf::hub` | K | |
| `model_catalog.py` | 449 | `silk-models::catalog` | K | |
| `model_endpoint.py` | 429 | `silk-models::endpoint` | K | |
| `prefix_stats.py` | 411 | `silk-core::prefix_stats` | K | |
| `tool_search.py` | 386 | `silk-core::tool_search` | K | BM25 |
| `classifier_hooks.py` | 382 | `silk-core::hooks::classifier` | K | |
| `session_affinity.py` | 355 | `silk-models::affinity` | K | D47/D91 |
| `role.py` | 339 | `silk-core::role` | K | |
| `endpoint_settings.py` | 335 | `silk-models::endpoint_settings` | K | |
| `spill.py` | 334 | `silk-ledger::spill` | K | |
| `gguf_meta.py` | 328 | `silk-models::gguf_meta` | K | |
| `suite_pins.py` | 321 | `silk-sandbox::pins` | K | D3 |
| `hf_cache.py` | 315 | `silk-models::hf::cache` | K | |
| `presets.py` | 312 | `silk-core::presets` | K | |
| `cost_ledger.py` | 303 | `silk-ledger::cost` | K | D90 |
| `blocking_seam.py` | 301 | `silk-core::wait` | C | `watch`-based |
| `control_seam.py` | 297 | `silk-tools::weave` | C | `WeaveControlClient` |
| `embeddings.py` | 291 | `silk-models::embeddings` | K | |
| `tool_discovery.py` | 287 | `silk-core::tool_discovery` | K | |
| `file_grants.py` | 287 | `silk-sandbox::grants` | K | + Windows rules |
| `toolset_build.py` | 285 | `silk-core::toolset_build` | K | recipe rebuild |
| `subagent.py` | 282 | `silk-core::subagent` | K | |
| `bobine_convert.py` | 276 | `silk-tools::documents` (client) | C | → `/v1/convert` |
| `rerank_server.py` | 268 | `silk-onnx-serve` / llama-server | D | replaced |
| `task_board.py` | 265 | `silk-ledger::board` | K | D58 |
| `run_control.py` | 265 | `silk-core::run_control` | K | |
| `grants.py` | 265 | `silk-sandbox::grant_store` | K | D35 |
| `decision_seam.py` | 262 | `silk-core::decisions::seam` | C | `watch` |
| `event_sink.py` | 254 | `silk-ledger::event_sink` | K | + rotation |
| `tool_groups.py` | 242 | `silk-core::tool_groups` | K | |
| `output_schema.py` | 238 | `silk-core::output` | K | |
| `decision_registry.py` | 238 | `silk-core::decisions::registry` | K | D59 |
| `remember.py` | 235 | `silk-ledger::history` | K | |
| `weave_contract.py` | 231 | `silk-tools::weave` | C | 24 hooks → control methods (§9.6) |
| `systemone.py` | 231 | `silk-models::systemone` | K | |
| `approval_floor.py` | 228 | `silk-sandbox::floor` | K | |
| `rerank_pool.py` | 219 | `silk-models::rerank` | C | client only |
| `prefix_guard.py` | 206 | `silk-core::prefix_guard` | K | I11 |
| `model_fallback.py` | 205 | `silk-models::fallback` | K | D87/D89 |
| `onnx_roles.py` | 202 | `silk-wire::onnx` | K | |
| `reflection.py` | 191 | `silk-core::reflection` | K | |
| `triage.py` | 185 | `silk-core::triage` | K | |
| `onnx_runtime.py` | 183 | `silk-onnx-serve` | D | ORT out of process |
| `main_thread_call.py` | 175 | — | D | D70 resolver not needed |
| `import_reach.py` | 171 | `silk-sandbox::import_reach` | C | G21, plugin roots |
| `classifier_binding.py` | 167 | `silk-core::hooks::classifier` | K | |
| `event_format.py` | 163 | `silk-wire::format` | K | |
| `tool_calling.py` | 157 | `silk-models::tool_calling` | K | native + fenced |
| `mcp_reach.py` | 145 | `silk-mcp::reach` | K | |
| `plan_discovery.py` | 144 | `silk-ledger::discovery` | K | + transcript stem |
| `model_errors.py` | 143 | `silk-models::errors` | K | |
| `bobine_pool.py` | 137 | `silk-runtime::onnx` | D/C | manager only |
| `messaging.py` | 127 | `silk-wire::message` | K | |
| `embroider_pool.py` | 126 | `silk-runtime::onnx` | D/C | |
| `classify_tool.py` | 124 | `silk-tools::classify` | K | |
| `pricing.py` | 122 | `silk-models::pricing` | K | |
| `load_floor.py` | 119 | `silk-sandbox::load_floor` | K | D77 |
| `decision_log.py` | 118 | `silk-ledger::decisions` | K | |
| `bobine_server.py` | 117 | `silk-onnx-serve` | D | |
| `tool_transport.py` | 116 | `silk-core::transport` | K | |
| `bobine_worker.py` | 116 | `silk-onnx-serve` | D | |
| `plan_render.py` | 115 | `silk-ledger::render` | K | mordant |
| `okf_knowledge.py` | 111 | `silk-tools::okf` | K | |
| `classifier_local.py` | 109 | `silk-models::classifier::rules` | K | |
| `version.py` | 102 | `silk-wire::version` | C | `env!("CARGO_PKG_VERSION")` + build-time git hash |
| `embed_prefixes.py` | 102 | `okfgraph::meta` | D | one source of truth |
| `run_context.py` | 96 | `silk-core::run_context` | K | |
| `signoff.py` | 93 | `silk-core::signoff` | K | |
| `protocols.py` | 86 | `silk-core::{engine, registry}` traits | K | |
| `usage.py` | 67 | `silk-core::limits` | K | |
| `credentials.py` | 66 | `silk-core::secrets` (not `silk-runtime`: `silk-models` and `silk-mcp` both resolve credentials, and `silk-runtime` sits above them) | K | D22 |
| `llama_server.py` | 50 | — | D | native llama-server |
| `knowledge_kinds.py` | 40 | `okfgraph::meta` | D | |
| `port_text.py` | 33 | `silk-nodes::labels` | K | |
| `tools/*` (19 files) | 6603 | `silk-tools::{files, search, plan, web, documents, okf, graph, node_dev, suites, toolchains, context}` | K/C | Appendix C |

<a id="appendix-b"></a>
## Appendix B — node and widget files

| Python file | Lines | Rust | What to read for logic (not layout) |
|---|---:|---|---|
| `nodes/agent.py` | 1440 | `silk-nodes::agent` + `silk-gpui::agent_body` | run thread, inbox/outbox, chat pulse protocol, history save, Clear context, G13 handling, queued prompts |
| `nodes/gguf_loader.py` | 1058 | `silk-nodes::gguf_loader` | eject on re-run, clamping from gguf_meta, slot sizing |
| `nodes/hf_download.py` | 920 | `silk-nodes::hf_download` | resume, progress, verification |
| `nodes/knowledge_graph.py` | 841 | `silk-nodes::knowledge_graph` | lane selection, re-embed |
| `nodes/toolbox.py` | 708 | `silk-nodes::toolbox` | `build_recipe`, `seen_tools`, attachers |
| `nodes/document_nodes.py` | 673 | `silk-nodes::documents` | 4 kinds |
| `nodes/model_picker.py` | 611 | `silk-gpui::model_picker` | provider listing |
| `nodes/graph_canvas.py` | 595 | — | D70 resolver; dropped |
| `nodes/classifier_loader.py` | 572 | `silk-nodes::classifier_loader` | |
| `nodes/opencode_endpoint.py` | 565 | `silk-nodes::opencode` | 2 kinds |
| `nodes/embedder_loader.py` | 553 | `silk-nodes::embedder_loader` | lane by file type |
| `nodes/silk_ports.py` | 491 | `silk-wire` + `silk-nodes::ports` | validators, labels, colours |
| `nodes/onnx_model_loader.py` | 439 | `silk-nodes::onnx_loader` | roles |
| `nodes/onnx_loader.py` | 403 | aliases | deprecated |
| `nodes/hf_cache_loader.py` | 377 | `silk-nodes::hf_cache` | |
| `nodes/inference_settings.py` | 374 | `silk-nodes::inference_settings` | |
| `nodes/ensemble.py` | 372 | `silk-nodes::ensemble` | |
| `nodes/role.py` | 367 | `silk-nodes::role` | |
| `nodes/prompt.py` | 349 | `silk-nodes::prompt` + `silk-gpui::composer` | modes |
| `nodes/toolset.py` | 331 | `silk-nodes::toolset` | |
| `nodes/classifier.py` | 319 | `silk-nodes::classifier` | |
| `nodes/reranker_loader.py` | 292 | `silk-nodes::reranker_loader` | |
| `nodes/endpoint.py` | 289 | `silk-nodes::{endpoint, model}` | 2 kinds |
| `nodes/pool_monitor.py` | 266 | `silk-nodes::pool_monitor` | |
| `nodes/chat_display.py` | 260 | `silk-nodes::chat_display` | |
| `nodes/task.py` | 259 | `silk-nodes::task` | |
| `nodes/model_endpoint.py` | 247 | `silk-nodes::model_endpoint` | |
| `nodes/plan_viewer.py` | 234 | `silk-nodes::plan_viewer` | sign-off actions |
| `nodes/mcp_server.py` | 234 | `silk-nodes::mcp_server` | |
| `nodes/orchestrator.py` | 227 | `silk-nodes::orchestrator` | |
| `nodes/toolchain.py` | 224 | `silk-nodes::toolchain` | probes |
| `nodes/worker.py` | 220 | `silk-nodes::worker` | |
| `nodes/task_hub.py` | 216 | `silk-nodes::task_hub` | |
| `nodes/hook_monitor.py` | 209 | `silk-nodes::hook_monitor` | |
| `nodes/jev_loader.py` | 186 | `silk-nodes::jev_loader` | |
| `nodes/model_fallback.py` | 185 | `silk-nodes::model_fallback` | dynamic inputs |
| `nodes/mcp_aggregator.py` | 168 | `silk-nodes::mcp_aggregator` | |
| `widgets/*` (15 files) | 3704 | `silk-gpui` | §16.2 |

<a id="appendix-c"></a>
## Appendix C — tool inventory (84 names)

| Group | Tools | Python source | Floor |
|---|---|---|---|
| Files (17) | `read_file`, `view_file`, `write_file`, `append_file`, `edit_file`, `insert_text`, `copy_file`, `move_file`, `delete_file`, `create_directory`, `list_directory`, `directory_tree`, `find_files`, `search_files`, `file_info`, `diff_files`, `ripgrep_search` | `tools/file_read.py`, `file_write.py`, `file_manipulate.py`, `ripgrep_tool.py` | read: ReadOnly; write: Mutating |
| Plan / tasks (9) | `plan_start`, `plan_view`, `plan_history`, `task_add`, `task_update`, `task_complete`, `task_rescope`, `task_claim`, `goal_revise` | `tools/task_tracker.py` | Mutating (held for sign-off where D-rules say) |
| Context (2) | `compact_context`, `recall` | `tools/context_tools.py`, `recall_tool.py` | ReadOnly |
| Web (6) | `web_search`, `research_by_category`, `check_sources`, `inspect_html_page`, `extract_document`, `web_download` | `tools/web_tools.py` | External (`web_download`: + Mutating) |
| Documents (1) | `convert_document` | `tools/document_tools.py` | ReadOnly (+ Mutating when writing output) |
| OKF (6) | `okf_search`, `okf_read`, `okf_traverse`, `okf_update`, `okf_supersede`, `okf_delete` | `tools/okf_tools.py` | read: ReadOnly; write: Mutating |
| Graph authoring (10) | `list_placeable_nodes`, `describe_graph`, `place_node`, `connect`, `disconnect`, `remove_node`, `list_node_settings`, `set_node_value`, `evaluate_graph`, `read_output` | `tools/graph_authoring.py` | Authoring (low/medium/high as Python) |
| Node dev (10) | `node_dev_declare`, `node_dev_reference`, `node_dev_scaffold`, `node_dev_write_kernel`, `node_dev_build`, `node_dev_prove`, `node_dev_load`, `node_dev_bench`, `node_dev_promote`, `node_dev_status` | `tools/node_dev_tools.py`, `node_dev.py` | §9.7 |
| Suites (4) | `list_suites`, `load_suite`, `reload_suite`, `request_relaunch` | `tools/suite_tools.py`, `self_modify.py` | Load / request |
| Delegation (3) | `delegate`, `delegate_parallel`, `list_workers` | `orchestrator.py` | inherits the worker's floors |
| Meta (2) | `search_tools`, `classify` | `tool_search.py`, `classify_tool.py` | ReadOnly |
| Toolchain presets (15) | `cargo_build`, `cargo_check`, `cargo_clippy`, `cargo_fmt`, `cargo_test`, `maturin_build`, `maturin_develop`, `ruff_check`, `ruff_format`, `mypy_check`, `radon_cc`, `radon_mi`, `run_python`, `weave_lint_check`, `test_filter` | `tools/toolchains.py`, `command_advice.py` | Process |

Python files with no tools of their own: `file_sandbox.py`, `file_locks.py` (→ `silk-sandbox`),
`tool_loader.py` (→ the WASM ToolLoader; Python `importlib` loading is dropped),
`tool_preview.py` (→ the ToolTree's preview), `command_advice.py` (→ toolchain error hints).

<a id="appendix-d"></a>
## Appendix D — hook and event vocabulary

**Hooks (16, names unchanged):** `before_run`, `after_run`, `before_model_request`,
`after_model_request`, `after_model_response`, `on_model_request_error`,
`before_tool_execute`, `after_tool_execute`, `wrap_tool_validate`,
`on_tool_validate_error`, `wrap_tool_execute`, `on_tool_execute_error`, `tool_denied`,
`after_compaction`, `on_output_validate_error`, `on_output_process_error`.

**Events:** `run.start`, `model.request`, `model.delta`, `model.response`, `model.switch`,
`tool.call`, `tool.result`, `tool.denied`, `run.steered`, `plan.summary`,
`decision.request`, `decision.response`, `chat.turn`, `worker.event`, `context.cleared`,
`run.result`, `run.finished`, plus `error`, `usage_limit`, `reflection`, `compaction`,
`final_result`; new in Rust: `prefix.changed`, `cost.update`.

<a id="appendix-e"></a>
## Appendix E — decision ids carried forward

Every D-number in Silk's `DESIGN_SPEC_DRAFT.md` (D1–D93) stays valid unless this plan says
otherwise. The ones this plan touches:

| Id | Subject | In Rust |
|---|---|---|
| D3 | build pins | `silk-sandbox::pins` |
| D4–D6 | tool search | §6.12 |
| D16–D18 | file access as a port | §8.1 |
| D19–D22 | MCP sessions, credentials by name | §13 |
| D23 | explicit plan identity | `PlanRef` |
| D24/D25/D40/D41 | compaction | §6.3 |
| D30, D35–D38, D48, D49, D51 | decisions | §6.10 |
| D44, I11 | prefix reuse | §6.3 |
| D45 | N named backends | `ModelRoute` |
| D47 / D91 | slot affinity, priced hold | §10.3 |
| D58 | task board | §6.11 |
| D59 | decision inbox dock | §16.2 |
| D60 | run identity | §7.3 |
| D62–D66 | ledgers | §7 |
| D69–D71 | graph authoring | §9.6 |
| D70 | main-thread canvas seam | **dropped** (control is thread-safe) |
| D75–D80 | self-modification | §9.7 |
| D83 | Weave contract list | **replaced** by `WeaveControlClient` (R9) |
| D85 | durable sink | §7.5 |
| D87–D90 | retries, cost as limit and record, successors | §10 |
| design rule "runs are atomic" | | **retired** (R2) |

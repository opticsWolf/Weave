# OKFgraph (Brocart) session store, Craie (CodeRadar plugin), and Silk as a plugin

*Written 2026-12-20 on branch `dev_okfgraph` (Weave and Silk, both from `dev_rustify`).*
*Revised 2026-12-20: the amendment "Direct CodeRadar RPC & native agent/workbench UI" is folded in. MCP is no longer used between Weave, Silk and CodeRadar. Silk becomes a plugin in one stage, and Weave draws its UI natively.*
*Revised again 2026-12-20 after review. Added: crash recovery (§3.5), the M1 latency bar (§4.4), compatibility pairings (§7.5), CodeRadar project eviction and leases (§10.2), and large content in the UI (§9.3).*
*Names (D8): OKFgraph is Brocart and the CodeRadar plugin is Craie in anything a Weave user sees.*
*Revised 2026-12-21: Canette (D9, §4.6), one general plugin repo for Craie and `embroider` (D10, §10.1), and one shared ONNX inference host (D11, §10.6, milestone M4a).*
*Revised 2026-12-22 after cross-repo review: shared loopback `embroider` access (D13, §10.6/§10.8), `weave-plugin 1.3` plugin-declared port types and built-in `dirpath_list` (D14, §7.5), OKFgraph 0.21.2 HTTP embedding backend (0.21.3 for M8), and M4b/M5/M8 status updates.*
*Revised 2026-12-22 for Weave 0.3.0 (M8 Wave 2): Weave 0.3.0 is merged and tagged; M6/M7 are complete and `lace-gpui`/`lace-widgets` are pinned to `v0.5.1`.*

| Repo | Base for this plan |
|---|---|
| Weave | `dev_okfgraph` (version 0.3.0) |
| Silk | `dev_rustify` @ `09e956a` (v0.5.6) |
| OKFgraph | 0.19.0 |
| CodeRadar | 0.17.1 |
| embroider | 0.17.1 |
| bobine | 0.13.0 |
| Lace-gpui (`lace-gpui`, `lace-widgets`) | v0.5.1 |

This plan supersedes the "Silk is compiled into `weave-gpui`" decision in [`SILK_RUST_PLAN.md`](SILK_RUST_PLAN.md) §17.1. It extends [`OKFGRAPH_INTEGRATION_PLAN.md`](OKFGRAPH_INTEGRATION_PLAN.md) with a second use of OKFgraph: Silk's own session data.

---

## 1. Goals

1. **OKFgraph is the database layer for the whole harness.**
   - Silk's chat transcripts, plans and tasks, and run history move from Macrame to OKFgraph.
   - Knowledge graphs and CodeRadar's code data are already in OKFgraph.
   - Nothing in Weave or Silk opens SQLite any more.
2. **Several databases, each with one job, not one database for everything** (§3).
3. **CodeRadar is a Weave runtime plugin.**
   - Weave can use it without Silk. Silk requires it, and Weave refuses to load Silk without it.
   - **One** CodeRadar process serves Weave's nodes and Silk's code tools alike, over a typed `craie.*` RPC. There is no MCP between Weave, Silk and CodeRadar.
4. **Silk becomes a Weave runtime plugin, in one stage.**
   - Silk's runtime, kinds and tools run as a plugin process.
   - Silk ships no UI code. It declares the UI surfaces it needs, and Weave draws them natively with generic agent/workbench addons built on Lace (§9).
   - At the end, Weave's build contains no `silk-*` crate.
5. **Bring in the current releases** of OKFgraph, embroider, bobine and CodeRadar.

## 2. Decisions

| # | Decision |
|---|---|
| D1 | **Python Silk is frozen on Macrame.** Rust Silk is the only path forward. No file compatibility with Python Silk is kept. |
| D2 | **No conversion of existing `.macrame` files.** This is early development with no outside users. Old files are ignored. |
| D3 | **One session database per workspace:** `<workspace>/.silk/session.okf`. It replaces `ledger.macrame`, `history.macrame` and `transcript.macrame`. |
| D4 | **If the session database's server can't start, the chat refuses to start.** The error says why and what to change. Nothing is ever dropped silently. |
| D5 | **CodeRadar ships as one Weave service plugin, `craie`,** owning the `craie` RPC namespace (`mode = "service"`, `rpc = "craie"`). Weave's Craie nodes compute on it over weave-node 2.0. Silk calls `craie.*` directly through the host's control channel (§7.3, §7.4). Standalone Silk (ACP, CLI) starts the same binary in `serve` mode and speaks the same RPC (§10.2). **MCP is not used between Weave, Silk and CodeRadar.** CodeRadar's own MCP server stays in the `coderadar` crate for outside clients such as IDEs. Silk's plugin manifest requires `craie`. |
| D6 | **Silk becomes a Weave runtime plugin in one stage** (§8). It ships no GPUI code, no UI pack and no declarative element tree. It declares the surfaces and controls it needs, and serves a small versioned agent/workbench contract, `weave-agent-ui/1`. Weave implements those surfaces natively as generic addons (§9). The earlier two-stage path (a compiled-in UI pack, then a declarative `weave-ui 1` protocol) is dropped. |
| D7 | **All of OKFgraph, CodeRadar, embroider, bobine, Lace-gpui, Weave and Silk are ours** and change as this plan needs. OKFgraph's schema grows to v12 for the session data (§4). A new Silk UI control may need a Weave change; that is accepted. |
| D8 | **Surface names.** In anything a Weave user sees (plugin ids, node kinds, RPC namespaces, UI labels, docs), OKFgraph is **Brocart** and the CodeRadar plugin is **Craie** (in the general plugin repo, D10; plugin id `opticswolf/craie`, namespace `craie.*`). Internals keep their names: the `okfgraph` and `coderadar` crates, `okf serve`, the `okf-ops/1` contract, `coderadar::api`. Renamed from Reticule on 2026-12-21, before the repo existed. |
| D9 | **Canette: a lean session-only server, built from the OKFgraph repo, not a fork.** The client half is already lean: Silk and Weave depend on `okfgraph` with `default-features = false, features = ["client"]` (no ONNX Runtime, no embeddings, no graph database). Canette slims the server half: a second binary from the same repo, built without `embed`, `vision` and `producer-sqlite`, plus `okf serve --mode session`, which serves only the session ops (§4.6). No repo split and no shared `okf-server-core` crate until a second server needs the lock, lease and blob code on its own. |
| D10 | **One general repo for Weave's own plugins, `opticsWolf/weave-plugins` (public, created 2026-12-21).** It holds Craie, `embroider` and bobine, and later first-party plugins, under one roof (§10.1). Silk is not in it: Silk keeps its own repo and ships its own plugin set (§8). Decided 2026-12-21. |
| D11 | **One inference host: `embroider`, a service plugin in the general repo** (§10.6). It replaces the model half of Silk's `silk-onnx-serve`; bobine's converter becomes its own plugin (O7). These two are the only components that use ONNX Runtime, and they share one copy of the library: both pin `ort =2.0.0-rc.13` with `load-dynamic`, the library ships inside `embroider`'s archive, and the bobine plugin requires that plugin and loads the library from its install directory. Craie uses `embroider` optionally (only for semantic/hybrid ranking and `compute_embeddings`, matching §10.5 and `plugins/craie/weave-plugin.toml`), while Silk requires `embroider`; both reach it over the OpenAI-style `POST /v1/embeddings` (plus rerank and image embeddings) it already serves. Weave, Craie and Silk ban `ort` in their dependency checks. One process means one ONNX Runtime library on disk, one copy of each model in memory, and one embedding model for every vector written into Brocart. Decided 2026-12-21. |
| D12 | **Brocart (the full OKFgraph server) becomes its own plugin, `opticswolf/brocart`, in `weave-plugins`** (§10.8). It owns the knowledge graphs the way Craie owns code databases: Silk, Craie, the `okf` CLI and IDEs attach to it, and the Brocart node kinds move out of Silk. Its embeddings come from `embroider` over `/v1/embeddings`, not from an ONNX Runtime linked into `okf` (D11). **Canette stays as it is:** a separate lean binary that Silk starts for the session database (transcripts, plans and tasks, run history), shipped next to Silk; it is not linked into Silk. Decided 2026-12-21. |
| D13 | **Shared loopback `embroider` access** (§10.6, §10.8). On loopback (`127.0.0.1` / `::1`), `embroider`'s admin routes (`/admin/load`, `/admin/unload`) do not require a bearer token, so Silk, Brocart and later Craie can share one running `embroider` process regardless of which client started it. A bearer token (`--token-stdin`) is mandatory whenever `embroider` listens on a non-loopback interface. Idle model eviction runs in `--weave-node` service mode as well as standalone, `POST /admin/shutdown` is refused with `403` in service mode, and Brocart unloads its view pins when a graph closes. Decided 2026-12-22. |
| D14 | **Plugin-declared port types (`weave-plugin 1.3`) and built-in `dirpath_list`** (§7.5). `dirpath_list` is a built-in `weave-core` type (id 123, base `list`) rather than a Silk-only type. `weave-plugin 1.3` adds `[[port_type]]` so plugins can declare their own typed handles (Brocart declares `okf_graph`, base `dict`). `embroider` and `bobine` stay on `weave-plugin 1.2` (whose schema accepts `weave-node 2.x`) because they declare no custom port types and remain compatible with `1.2` hosts. Until M7 removes `weave-silk`, `TypeRegistry::register_declared` adopts unclaimed host custom types in place so compiled-in Silk and Brocart coexist without a WL330 collision. Decided 2026-12-22. |

**Open questions:**

| # | Question | Proposal |
|---|---|---|
| O1 | ~~The general plugin repo (D10): name and visibility~~ | **Closed 2026-12-21:** `opticsWolf/weave-plugins`, public, created. |
| O7 | ~~Where bobine's document converter goes~~ | **Closed 2026-12-21:** bobine becomes its own plugin in `weave-plugins` (§10.7), sharing `embroider`'s ONNX Runtime library (D11). |
| O8 | ~~A shorter name for the inference plugin (`embroider-onnx-serve`)~~ | **Closed 2026-12-21:** the plugin is called `embroider` (plugin id `opticswolf/embroider`, binary `embroider`). Its Cargo package is `embroider-plugin`, because the workspace also depends on the `embroider` crate; the crate keeps its own versions and tags in its own repo. |
| O2 | How Silk makes sure CodeRadar is installed | Bundled in the installer. A dev build downloads it on first use, pinned by URL and SHA-256 (§7.5). |
| O3 | Which plain files stay files | All of them: `spend.jsonl`, the run event logs, spilled tool output, and the memory node's JSONL (§3.3). |
| O4 | ~~Where the stage-1 Silk UI pack lives~~ | **Closed by D6.** `crates/silk-weave-ui` is not created. |
| O5 | Push `dev_okfgraph` on both repos | When the first milestone lands. |
| O6 | Where the generic agent/workbench widgets live | Generic widgets (transcript view, composer, list with item actions) in `lace-widgets` in the Lace-gpui repo. The `weave-agent-ui/1` binding and surfaces in a new Weave crate, `crates/weave-agent-ui` (§9.2). |

## 3. Database architecture

### 3.1 The databases

| Database | Location | Owner process | Holds | Written by |
|---|---|---|---|---|
| **Session** | `<workspace>/.silk/session.okf` | `okf serve`, started by Silk's `OkfDaemonManager` with `--idle-exit` | transcripts, plans and tasks, run history, recall index, large message blobs | the Silk plugin only |
| **Knowledge graph(s)** (shown in Weave as Brocart graphs) | wherever the user puts them (default `.okfgraph/okfgraph.db`) | `okf serve`; from M4b the Brocart plugin (D12, §10.8) | concepts, chunks, images, embeddings | the Brocart plugin's node kinds; Silk's tools; the `okf` CLI; IDEs |
| **Code** | the repo's CodeRadar database | `okf serve`, started by CodeRadar | annotations, comments, edit history (provenance chain), optional code-entity vectors | the `craie` plugin |

Plain files are listed in §3.3.

### 3.2 Why separate databases

- **Blocking.** One `okf serve` runs one op at a time (`op_lock`). While a job runs (`reembed`, `import_files`, `sync` and so on), every write is refused with `409 JOB_IN_PROGRESS`. If chats shared a database with a knowledge graph, re-embedding that graph would stop chats from being saved for minutes.
- **Embedding models.** Each database is pinned to one embedding space. Session data needs no embeddings. A knowledge graph and a code graph may use different models.
- **Lifecycle and privacy.** Deleting one workspace's chat history must not touch a shared knowledge graph. A knowledge graph may be shared or exported; transcripts should not travel with it.
- **Failure isolation.** A damaged or locked knowledge graph must not stop chats, and the other way round.

**Why one session database, not three.** The three Macrame files link to each other: a message names its run (`INRUN`), a task is claimed by an agent, and a compaction replaces messages. In one database those are real relationships and one query. It also means one server process per workspace instead of three.

**Cross-database links are ids, not relationships:**
- CodeRadar's provenance `session_id` is set to Silk's conversation id. "Which edits did this chat make" is then one CodeRadar query, and "which chat made this edit" is one session-database lookup.
- A message that cites a concept stores the knowledge graph's path and the concept id, as it does today.

### 3.3 What stays a plain file

| File | Why it stays a file |
|---|---|
| `~/.weave/silk/spend.jsonl` | One line per paid run, appended and rarely read. A database adds nothing, and a broken ledger must never fail a run. |
| Run event logs (`RunSink` JSONL) | High-volume append-only debug output. They are read as text. |
| Spilled tool output (`SpillWriter`) | Large, temporary and swept by age. Files are the right container. |
| Memory node JSONL | Its own reasoning stands (`silk-nodes/src/kinds/memory.rs`): user-editable, diffable, and no engine needed. |

This is proposal O3: any of these can move into the session database later without changing the design.

### 3.4 Processes, per Weave window with Silk

| Process | When it runs |
|---|---|
| `weave-gpui` | always |
| Silk plugin service (`silk-weave-plugin`) | while the Silk set is loaded (§7.1) |
| Craie plugin service (`craie --weave-node`) | while the Craie set is loaded. One process serves Weave's nodes and Silk's code tools. |
| `okf serve` for the session | while a chat is open |
| `okf serve` for the code database | while a CodeRadar op needs it |
| `okf serve` per knowledge graph in use | while that graph is in use |
| `embroider` plugin service | while a set that requires it is loaded and a model is in use (D11, §10.6) |
| `llama-server` | optional model host, as today |

There is no `coderadar mcp` process. Every `okf serve` takes leases and exits on `--idle-exit`, so idle databases cost no process. If the count becomes a problem, OKFgraph can later let one owner serve several databases. That is not part of this plan.

### 3.5 Crash recovery

A hard crash of `weave-gpui`, the Silk plugin or an `okf serve` must never leave the next open blocked or the history wrong.

**Locks and leases (what OKFgraph 0.19 already does):**
- The `<db>.lock` write lock is an OS file lock (`fd_lock`), so it is released when its process dies, however it dies. `cleanup_write_lock_file` removes an idle sidecar file, and `okf doctor` reports one that is left behind.
- A lease lives 60 s (`LEASE_TTL`) unless renewed. A crashed client's lease expires on its own, and `--idle-exit` then stops the server.
- Discovery (`client::discover`) checks that the server in `<db>.serve.json` answers for this database. A stale record, including one whose pid was reused, is ignored and a new server is started.
- If `okf serve` outlives a crashed client, the next open finds it through discovery and reuses it. No wait for the lease to expire.

**Plugin children (new in M5):**
- A child exits when its stdin closes. The weave-node SDK does this, so a plugin cannot forget it.
- On Windows the host puts its children in a Job object with kill-on-close, so a crashed `weave-gpui` cannot leave orphans. On Linux the child also asks for `PR_SET_PDEATHSIG`. Grandchildren that Silk starts (`okf serve`, model hosts) are left alone: they have their own leases and idle exit.

**In-flight work (session database):**
- `history_run_start` records an `owner` on the `Run`: the plugin instance id and pid. Its `status` is `running`.
- When `SessionStore` opens, it calls a new op, `history_reap {owner}`. That op marks every `running` run with a different, dead owner as `interrupted`. Each change is a new version, so nothing is rewritten.
- In the same transaction, task claims held by those runs are released as a `TaskRevision` with actor `system` and rationale "run interrupted".
- **Transcripts:** only completed turns are appended, so a crash loses at most the assistant text that was still streaming. The conversation's head stays at the last complete turn. The node and the transcript view show "interrupted" with a resume action.
- **Detached computes:** when the plugin child restarts (§7.1), every instance that was `detached` reports `finished` with an `interrupted` error. A node is never left running forever.

## 4. OKFgraph 0.20.0: schema v12 for session data

### 4.1 Principles

- **Additive.** The migration from v11 to v12 only adds tables, relationships and indexes, and is idempotent. It follows the v10→v11 pattern: `IF NOT EXISTS` DDL, index creation, then the version bump under the `<db>.lock`. `okf-ops/1` gains ops and changes none.
- **No embeddings needed.** None of the session ops loads a model. A session database works with no model configured, and `/health` shows no engine loaded. Recall uses full-text search; an optional vector arm works only when the database has a model pinned.
- **History is never rewritten.** A new version supersedes the old one, as `Annotation` does today: `valid_from`/`valid_to` plus `SUPERSEDES`. Rewinds, forks, task status changes and compactions all add rows.
- **Atomic decisions on the server.** The server already runs one op at a time, so a write that takes an `expected_revision` (or `expected_seq`) is a compare-and-set. This replaces Silk's per-file decision lock (D63–D66). A loser gets `REVISION_CONFLICT` with the current revision and nothing is written.
- **The same canonicalizers.** File paths go through `normalize_file_path`. Large content is hashed with BLAKE3 under its own domain (`okfgraph.session_blob.v1`).

### 4.2 Tables

The tables mirror the three Macrame designs, which are documented at the top of `silk-ledger/src/transcript.rs`, `task.rs` and `history.rs`.

**Transcript** (T11: the full context as a tree):

| Table | Key | Columns |
|---|---|---|
| `Conversation` | `conv_id` | `title`, `agent`, `created_at`, `parent_conv`, `fork_point`, `retired` |
| `Entry` | `conv_id:seq` | `conv_id`, `seq`, `kind` (`message` \| `compaction` \| `branch_summary`), `parent` (key), `at`, `role`, `message` (the turn as JSON), `text` (plain text for search), `run_id`, `first_kept`, `from_leaf`, `meta` |
| `Head` | `conv_id:version` | `conv_id`, `leaf`, `seq`, `valid_from`, `valid_to` |
| `Blob` | BLAKE3 hex | `size`, `mime`, `data` |

**Plan and tasks** (D63–D66):

| Table | Key | Columns |
|---|---|---|
| `Plan` | `plan_id` | `goal`, `acceptance`, `revision`, `created_at`, `updated_at` |
| `Task` | `plan_id:task_id:version` | `plan_id`, `task_id`, `title`, `status`, `parent`, `order`, `note`, `origin`, `version`, `valid_from`, `valid_to` |
| `TaskRevision` | `plan_id:n` | `plan_id`, `n`, `at`, `actor`, `op`, `args` (JSON), `rationale`, `deviation` |
| `Agent` | `actor` | `name`, `first_seen` |

**History** (§17):

| Table | Key | Columns |
|---|---|---|
| `Run` | `run_id` | `agent`, `conv_id`, `goal`, `started_at`, `ended_at`, `status` (`running` \| `done` \| `failed` \| `cancelled` \| `interrupted`), `owner` (plugin instance id and pid, §3.5), `turns`, `outcome` (JSON) |
| `Turn` | `run_id:index` | `run_id`, `index`, `role`, `text`, `at`, `tools`, `files` |
| `Compaction` | `run_id:n` | `run_id`, `n`, `dropped`, `kept`, `rationale`, `at` |

**Relationships:**
- `PARENT` (Entry → Entry)
- `IN_CONV` (Entry → Conversation)
- `HEAD_OF` (Head → Conversation)
- `FORKED_FROM` (Conversation → Entry)
- `REPLACES` (Entry → Entry; a compaction → what it stands for)
- `HAS_BLOB` (Entry → Blob)
- `IN_RUN` (Entry → Run, Turn → Run)
- `HAS_TASK` (Plan → Task)
- `SUBTASK_OF` (Task → Task)
- `HAS_REVISION` (Plan → TaskRevision)
- `CLAIMED_BY` and `DONE_BY` (Task → Agent)
- `BY_AGENT` (Run → Agent)
- `TOUCHED` (Entry → CodeEntity, Run → CodeEntity). `CodeEntity` already exists in v11; a file anchor is a `CodeEntity` of kind `file`.
- `SUPERSEDES` gains `FROM Head TO Head`, `FROM Task TO Task` and `FROM Compaction TO Run`.

**Indexes:** full-text indexes on `Entry.text` and `Turn.text`.

### 4.3 Ops (about 30 new; 48 → about 78; as built 37, 48 → 85, see §4.5)

| Group | Ops | Notes |
|---|---|---|
| Transcript | `transcript_create`, `transcript_append`, `transcript_head`, `transcript_context`, `transcript_rewind`, `transcript_fork`, `transcript_compact`, `transcript_list`, `transcript_entry` | `append` takes a batch and `expected_seq`. Entry, edges, blobs and the new head land in one transaction. `context` walks from the head and honours the newest compaction on the path (T11 §5.2). It returns the stored `message` JSON exactly. |
| Blobs | `blob_put`, `blob_get` | Content over 4 KiB, and every tool result, is stored once and referenced by hash (R6). `append` may carry blobs inline. `blob_get` takes an optional byte range (`offset`, `len`), so a reader can fetch a large result in pieces. Each entry stores a `preview` (the first 4 KiB as text) with the hash and size, so listing never loads the blob. |
| Plan | `plan_start`, `plan_get`, `task_add`, `task_update`, `task_complete`, `task_rescope`, `task_claim`, `goal_revise`, `plan_revisions` | Every write takes `expected_revision`. `done` and `dropped` need a rationale. Nothing is deleted (Doctrine V). |
| History | `history_run_start`, `history_run_finish`, `history_turn_append`, `history_compact`, `history_recall`, `history_runs`, `history_reap` | `recall` is full-text search, with a vector arm only on a database with a model. `reap` marks dead owners' runs `interrupted` and releases their task claims (§3.5). |
| Session | `session_export`, `session_import`, `session_stats` | A JSON document for backups and test fixtures. `import` validates everything before writing, like `annotations_import`. |

**Contract work:**
- typed params and outputs in `meta::contract`;
- recorded fixtures in `tests/contract/okf-ops-1/`;
- Python `OPS`, which grows with them;
- `scripts/check_client_tree.py`, which keeps the `client` feature free of lbug, ORT and SQLite.

### 4.4 Acceptance

- A v11 database migrates to v12 on its first writable open. A repeated open is a no-op, and an interrupted migration re-runs cleanly.
- A session database runs with no model configured, and no session op loads one.
- Two clients race `task_claim` on one task: exactly one wins, and the other gets `REVISION_CONFLICT` with nothing written.
- **Transcripts:**
  - append, rewind, fork and compact round-trip through `transcript_context` byte for byte, against Silk's current `silk-ledger` transcript tests ported to ops;
  - **Latency bar for M1** (10,000 appends to one conversation on loopback, Windows dev machine, release build). One append is one turn: a batch of up to 16 entries with no blob over 4 KiB.
    - Target: p95 under 5 ms and p99 under 20 ms per `transcript_append`, flat from the first append to the 10,000th.
    - Stop line: if p95 is over 20 ms, M2 does not start until the design is revisited, for example fewer index updates per append. It is never fixed by dropping or delaying writes (D4).
    - The numbers are recorded in OKFgraph's bench output, so later releases can be checked against them.
- `history_recall` finds turns by keyword.
- **Reap:** a run started by a dead owner is `interrupted` after `history_reap`, its task claim is released by a `system` revision, and a second reap changes nothing.
- **Crash:** with `okf serve` killed hard while it holds the write lock, the next open starts a new server at once, with no manual cleanup.
- **Large content:** a 1 MiB tool result stored as a blob reads back exactly. If Ladybug `BLOB` columns prove slow at that size, blobs move to content-addressed files under `<db>.blobs/` with the same hash contract. That is an OKFgraph-internal change.
- Released as **OKFgraph 0.20.0** on crates.io and PyPI.

### 4.5 As built (M1, OKFgraph `dev_weave`, 2026-12-20)

Where the build differs from §4.2–4.4:

- **37 ops, not about 30** (48 → 85). The additions over §4.3 are `transcript_redact`, `transcript_path`, `history_run`, `history_turns`, `history_compactions`, `history_touched` and `history_used`.
- **Plan conflicts are data, not errors.** A plan or task write with a stale `expected_revision`, on a closed task, on a task another agent has claimed, or a second `plan_start`, returns `status: "conflict"` with `conflict.reason` (`stale_revision` \| `task_closed` \| `claimed` \| `plan_exists`) and the current state; nothing is written. `REVISION_CONFLICT` is kept for a stale `expected_seq` on `transcript_append`. This changes the `task_claim` race in §4.4: the loser gets a `claimed` conflict, not an error. Silk's M2 port must branch on `status`.
- **Versioned rows instead of relationships for plans and heads.** The current row keeps the plain key (`conv_id`, `plan_id`, `plan|task`); older versions get a suffixed key (`conv|v<N>`, `plan|r<rev>`, `plan|task|v<N>`) and a `valid_to`. `as_of` reads pick the version that was valid then. So `HEAD_OF`, `HAS_TASK`, `HAS_REVISION`, `CLAIMED_BY`, `DONE_BY` and the new `SUPERSEDES` endpoints are not built; the keys and columns carry the same links.
- **Deferred:** `TOUCHED` (needs CodeRadar's `CodeEntity` anchors; `history_touched` reads the turn's `files` column for now) and `SUBTASK_OF` (`Task.parent` is a column). Both can be added later without changing an op.
- **Relationships built:** `PARENT`, `IN_CONV`, `FORKED_FROM`, `REPLACES`, `HAS_BLOB`, `IN_RUN`, `BY_AGENT`, `COMPACTS`. FTS covers `Entry.text`, `Turn.text` and `Run.goal`.
- **Blobs:** an offloaded entry keeps `content: ""` (text) or `null` (structured) and the hash, not a 4 KiB `preview`. Readers that list entries show the size and fetch with `blob_get` (range read, default 1 MiB, max 4 MiB). **Carry forward to M7:** the §9.3 contract (`{preview, size, mime, blob}`) stays unchanged; Silk builds `preview` itself (see §9.3).
- **Carry forward to M2:** Silk's `TaskLedger` port branches on `status` (`applied` \| `conflict` \| `no_plan`) and maps each conflict `reason` to its own result type. A conflict is never treated as an RPC or database failure.
- **New error codes:** `REVISION_CONFLICT`, `UNKNOWN_CONVERSATION`, `UNKNOWN_ENTRY`, `UNKNOWN_BLOB`, `UNKNOWN_RUN`.
- **Checkpoint policy (the latency finding).** Ladybug keeps a version of a row per `SET` until a checkpoint. The head row is updated on every append, so latency grew linearly (3.5 → 6 ms over 5,000 appends) and the automatic checkpoint stalled for about 6 s. An explicit `CHECKPOINT` costs about 150 ms at any interval, so the store now runs one every 1,000 session writes. Measured through the Router over 10,000 appends: p50 3.74 ms, p95 4.19 ms, p99 5.16 ms, max 239 ms (a checkpoint). The bar in §4.4 is met. Later option: an idle-time checkpoint in `okf serve`, which would take the 239 ms off the write path.
- **Tests:** `tests/session_ops.rs` (append/path/head versions, blobs, compact/rewind/fork/context, plan conflicts and `as_of`, an 8-thread claim race, history and reap, export/import round trip), an HTTP round trip in `server`, the v11 → v12 migration test, and an ignored latency bench (`append_latency_bench`, asserts p95 < 5 ms).

### 4.6 Canette: the lean session server (OKFgraph 0.21.0, milestone M1b)

Why: `.silk/session.okf` only ever needs the session ops, yet today it is served by the full `okf` binary with ONNX Runtime, the vision stack and the KG tooling linked in. Silk ships that server with every install (M7/M8), so its size and start-up cost matter.

What:
- **Build profile.** A `canette` binary from the OKFgraph repo, built with `server` (and so `store`) but without `embed`, `vision`, `external` and `producer-sqlite`. The graph database stays: the session tables are part of schema v12. Release assets carry it next to `okf`.
- **Session mode.** `okf serve --mode session` (the default and only mode in `canette`) accepts the 37 session ops plus `ping`, `status` and the lease/lock ops. Any other op is refused with a clear error naming the mode. No model is ever loaded. Wire contract: `okf-ops/1`, the session subset; no new contract name.
- **Same server core.** Locking (`<db>.lock`), leases, `--idle-exit`, the HTTP loop, the BLAKE3 blob store and the checkpoint policy are the same code as `okf serve`, so the two binaries cannot drift.
- **Silk.** `SessionStore` looks for `canette` first (`SILK_CANETTE`, then the plugin and install paths), and falls back to `okf`. D4 still holds: if neither starts, the chat refuses to start.

First check: whether `okfgraph` compiles with `server` but without `embed`. The feature list allows it, but the server or the router may assume embeddings in places; those become `cfg` gates.

Acceptance:
- `cargo build --no-default-features --features server` builds; `cargo tree` for `canette` shows no `ort`, `image` or `rusqlite`.
- The session op test suite (`tests/session_ops.rs`) passes against `canette`; a KG op against it is refused with the session-mode error.
- Binary size and cold start are measured against `okf` and recorded in the release notes.
- Silk's M2 tests pass with `SILK_CANETTE` set, and with only `okf` available.

As built (2026-12-21):
- **OKFgraph:** released in 0.21.0 (0.21.1 current). `canette` ships inside each platform archive next to `okf`; there is no separate asset. 23.8 MiB vs 44.7 MiB for `okf`; server cold start about the same (480 vs 486 ms).
- **Silk** (`dev_okfgraph`, merge `c4d9f2e`): `OkfDaemonManager::ensure_session` resolves `canette` (explicit option, `SILK_CANETTE`, `~/.weave/silk/bin`, `PATH`) and falls back to `okf serve --mode session`; a session-mode refusal is the typed `SessionModeRefused`. CI runs the session tests against both. Canette is the default for the session database in code.
- **Packaging** (done 2026-12-21): `packaging/sidecars.json` pins `okf` and `canette` from the OKFgraph 0.21.1 archive (`weave-dev sidecar install canette`), and Silk's lookup finds the installer's layout (`~/.weave/silk/bin/canette/canette[.exe]`, Silk `47a6a8c`; before that an installed `okf` was never found either). With M7 the binary moves into Silk's own plugin archive.
- **To profile:** a full `SessionStore` open measured about 2.9 s with either server, against 0.5 s server start; the rest is Silk's open path (probe, version check, handshake).

## 5. Silk session store on OKFgraph

### 5.1 Shape

`silk-ledger` keeps its public types, and its backend changes:

| Type | Today | After |
|---|---|---|
| `TranscriptLedger` | Macrame concepts and edges | `transcript_*` and `blob_*` ops |
| `TaskLedger` | Macrame plus per-file decision lock | `plan_*` / `task_*` ops with `expected_revision` |
| `HistoryLedger` | Macrame concepts plus FTS5 recall | `history_*` ops |
| `LedgerRegistry` | one Macrame handle per file | one `Daemon` (from `silk-okf`) per workspace session database |
| `CostLedger`, `RunSink`, `SpillWriter` | plain files | unchanged |

The consumers barely change: `silk-acp/src/lib.rs`, `silk-nodes` (`agent`, `task`, `task_hub`, `plan_store`, `plan_viewer`) and `silk-runtime`. They keep calling the same methods. `plan_store`'s "a plan file is a Macrame ledger" read becomes "a workspace's plan is in its session database".

### 5.2 Steps

1. Bump `okfgraph` to 0.20.0 (`client` feature). Add typed wrappers for the new ops to `silk-okf::Ops`.
2. Add `SessionStore` in `silk-ledger`: it opens or starts the workspace's `okf serve` through `OkfDaemonManager`, holds the lease, and fails with a typed error carrying the fix text (D4).
3. Re-implement `TranscriptLedger`, `TaskLedger` and `HistoryLedger` over `SessionStore`. Delete `store.rs` (the Macrame primitives, including `py_json`: D1 removes the need for Python's byte layout).
4. Replace `LedgerKind`'s three file names with the one session path. Remove the kind stamp (D62); one database has no wrong-kind open.
5. Delete `macrame-db` from `Cargo.toml` and the lock.
6. **Weave `deny.toml`:**
   - The `macrame` exemption goes, and `rusqlite`, `libsqlite3-sys` and `libsql` are banned outright.
   - `cargo xtask pins` in Silk drops its Macrame checks.
7. **Shutdown:** `LEDGERS_SHUTDOWN` becomes "release the session lease". The server flushes on its own. `silk-runtime`'s shutdown step 5 changes to match.

### 5.3 Acceptance

- `silk-ledger`'s tests (`tests/ledger.rs`), `silk-nodes/tests/transcript_ledger.rs` and `silk-runtime/tests/runtime.rs` pass against a real `okf serve` on a temp workspace. Targeted test files only, not the whole suite.
- **Lockfile:** `cargo tree -i libsql` and `cargo tree -i rusqlite` find nothing in either workspace.
- **Server down:** with no `okf` binary on the path, opening a chat fails with the D4 message and writes nothing.

## 6. CodeRadar as a library

CodeRadar 0.17.1 is one crate (`coderadar`, on `core_indexer`) with no features. Both crates always link:
- `pyo3` with `extension-module`, which causes link trouble in a normal executable;
- `embroider`, which brings ONNX Runtime.

The plugin is its own process, so ONNX Runtime is allowed there. The Python binding is still in the way.

**Changes (CodeRadar 0.18.0):**

| Change | Detail |
|---|---|
| Features | `python` (pyo3 + `extension-module`), `embed` (embroider, ort), `cli`, `mcp`. The default keeps today's product: all four on. `craie` builds with `--no-default-features --features embed`. |
| Library API | `coderadar::api`: `Project::open(root, config)` and typed functions for the 33 shared ops plus `cycles` and `coupling`, returning the same rows as the JSON output (with `schema_version`). The CLI, MCP and Python front ends become thin layers over it, and `craie`'s RPC is another one. |
| Serde types | Every `coderadar::api` param and row type derives `Serialize`/`Deserialize`, so the `craie.*` RPC (§10.3) is the API's types on the wire, not a second schema. |
| Session id and dry run | Mutations take the caller's `session_id` and `dry_run` as typed parameters. `session_id` flows into `provenance_record_edit`; Silk passes its conversation id. |
| Concurrency | `Project` is shareable across threads: reads run concurrently, mutations and reindexes are serialized per project. A long read never blocks another read. |
| External embeddings | An embedding lane over HTTP (`/v1/embeddings`), so a CodeRadar process can use `embroider` (D11) instead of loading its own model. The lane is compiled without the `embed` feature, so Craie links no ONNX Runtime. |

**Acceptance:**
- `cargo build -p coderadar --no-default-features --features embed` links into a plain binary with no pyo3.
- CLI, MCP and Python parity suites pass unchanged.

**As built (CodeRadar 0.18.0, tag `v0.18.0` at `8fd3977`):**
- Features as above; `core_indexer` has `python`, `embed`, `watcher` and `dynamic-ort`. The `embed,cli` build is a plain `coderadar` binary with no pyo3.
- `coderadar::api::Project` has the 33 shared ops plus `cycles` and `coupling`. Params are typed serde structs; rows are `Row`, a transparent wrapper over the JSON value the CLI prints, so the RPC carries the same rows but no per-row schema. Mutation params default to `dry_run: true`.
- HTTP embeddings: `[embedding] endpoint_url`, `api_key_env`, `timeout_ms`; rustls, works without `embed`.
- **Resolved by CodeRadar 0.19 (2026-12-21): per-project engines.** Each `Project` now owns an engine with a published generation, reads never wait on another root, and same-root engines share one write permit (`docs/plan-multi-project-engine.md` in CodeRadar, steps 1–4; steps 5–6 are M4). The original gap: `Project` was a handle on CodeRadar's single process-wide engine. Per-project mutation locks and a shared read gate are in place, but an op on another root reloads that root's graph, and the switch waits for running reads. One repo per process meets §6; §10.2's "one loaded `Project` per root" does not hold yet. M4 needs per-`Project` engine instances (CodeRadar 0.18.x/0.19); the API does not change.

## 7. Weave plugin host extensions

Silk as a plugin needs six things the plugin host does not have yet; CodeRadar needs service mode, RPC namespaces and provisioning. These go into **weave-node 1.4** (process binding) and **weave-plugin manifest 1.2**.

### 7.1 Service components

**Today:** a process component computes on demand, and several evaluations can each get their own child.

**New:** `mode = "service"` on a `[[component]]`:
- **Lifetime:** exactly one child for the set. It starts when the set loads and stays up until the set unloads.
- **Routing:** every kind of the component computes on that one child.
- **Crashes:** a crash restarts the child with backoff, and its instances rebuild from state as today.
- Silk needs this because its rule is one runtime per process (§3.1 of the Silk plan). CodeRadar needs it so that one process holds each repo's graph for nodes and Silk alike.

### 7.2 Detached computes

`silk.agent` and `silk.orchestrator` hand their work to a run that outlives the compute call. That is today's `DetachedLive` over `weave_core::LiveHandle`.

**New frames:**
- **child → host:** `{"op": "detached", "instance": n}` ends the compute call without ending the node's work. Later `display`, `stream`, `progress` and `pulse` frames tagged with the instance go to the node's live handle. `{"op": "finished", "instance": n, "outputs": ..., "error": ...}` ends it.
- **host → child:** `{"op": "cancel", "instance": n}`.
- **Throughput:** the host coalesces text to ≤ 30 Hz per node, as `CoalescingDetachedLive` does in-process today (`weave-silk/src/live.rs`). The guarantee is kept: frames concatenate byte for byte to what the run produced.

### 7.3 A control channel back to the host

Silk's agents edit the document: graph-authoring tools, the `node_dev_*` tools, and the `silk.*` control namespace. Today that runs in-process through `Local::with_session`. Silk's code tools also need to call CodeRadar.

**New:**
- **Transport:** a child that asks for the `control` capability may send `{"op": "control", "id": k, "request": <weave-control JSON-RPC>}` on its pipe and gets `{"op": "control_result", "id": k, ...}`.
- **Same contract as any client:** the requests are weave-control 1.x. An agent's edit is still one undoable op, exactly as for any control client.
- **Calls into other plugins:** a `control` request whose method is in another set's RPC namespace (for Silk, `craie.*`) is forwarded to that set's service child (§7.4). The caller must list the namespace in its manifest (`[plugin] calls = ["craie"]`); an unlisted namespace is refused.
- **Events:** a subscription method streams document events (node added or removed, run state) to the child.
- **Grants:** `control` is a capability with scopes (`read`, `edit`, `node_dev`), granted like the existing ones. A refusal refuses the set, as today.

### 7.4 Plugin RPC namespaces and asynchronous routing

A set may claim one RPC namespace (`[plugin] rpc = "silk"`, `rpc = "craie"`). Two sets claiming the same namespace is a load error.

**Frames:**
- **host → child:** `{"op": "rpc", "id": k, "method": "<ns>.<name>", "params": ...}` and `{"op": "rpc_cancel", "id": k}`.
- **child → host:** `{"op": "rpc_result", "id": k, "result": ...}` or `..., "error": ...}`.

**Who reaches a namespace:**
- Weave's control server forwards every `<ns>.*` request to the set's service child. External clients (MCP, scripts) reach Silk and CodeRadar through Weave's one control endpoint, as they do today.
- Weave's own UI addons (§9) call the agent plugin's namespace the same way.
- Other plugins reach it through their control channel (§7.3).

**Routing must never block** (the main new risk; see §13):
- The host reads each child's pipe on its own task, and that task only parses frames and hands them off. It never waits on another plugin.
- Each forwarded request is its own task. Replies are matched by id, so they may arrive in any order.
- Each call has a timeout. When the caller cancels or times out, the host sends `rpc_cancel` to the target.
- A slow `craie.*` call therefore never holds up `silk.*` control traffic, document events or `detached` stream frames.
- The child side has the same duty: a service child must accept new frames while earlier RPCs run. The weave-node SDK provides this, so a plugin writes handlers, not a frame loop.

### 7.5 Requirements and provisioning

`[plugin] requires` and rule WL306 already exist. What's new is installation:
- **A pinned source list:** `packaging/plugins.json`, in the style of `packaging/sidecars.json`. It holds first-party sets by id, version, per-platform URL and SHA-256.
- **Commands:**
  - `weave-control plugins.install <id>` installs a set to `~/.weave/plugins/<publisher>/<id>/` after checking its digest;
  - `plugins.ensure` installs every missing set a loading set requires.
- **The installer** bundles the sets that the Weave+Silk distribution ships (D5, O2). A dev build installs missing ones on first use.
- **Missing and can't install:** the set that needs it is refused, and the report says what's missing and how to install it (D4's rule applied to plugins).

**Compatibility, checked rather than assumed.** There are five versioned contracts (weave-node, weave-control, `weave-agent-ui`, `okf-ops`, `craie-rpc`), so every entry in `packaging/plugins.json` carries its pairing:

```json
{ "id": "opticswolf/silk", "version": "0.6.0",
  "weave": ">=0.3,<0.4",
  "contracts": { "weave-node": "1.4", "weave-control": "1", "weave-agent-ui": "1", "okf-ops": "1" },
  "requires": { "opticswolf/craie": ">=0.1,<0.2" },
  "calls":    { "craie-rpc": "1" } }
```

- **`plugins.ensure`** picks the newest version that fits this Weave and every other loaded set. When none fits, it refuses and names the conflict.
- **At load**, the host checks the same pairing against the manifest and the handshake. A mismatch is a load error naming both versions, never a silent downgrade.
- **CI** (in Weave, Silk and `craie`) checks that `plugins.json` is consistent: every `requires` resolves, and every `calls` contract is served by a version in range. The docs get a generated table of which `craie` pairs with which Silk and Weave release.

**Manifest formats (`weave-plugin 1.2` and `1.3`, D14):**
- `weave-plugin 1.2` accepts both `weave-node 1.4+` and `weave-node 2.x`. Plugins that only use built-in port types (`embroider`, `bobine`) stay on `1.2`.
- `weave-plugin 1.3` adds `[[port_type]]` (`name`, `base`, `description`, `encoding`, `required_keys`, `schema`), registered in the engine's `TypeRegistry` on load (and unregistered on unload) so plugins like Brocart (`okf_graph`) stay strongly typed without `weave-silk`. Older `1.2`-only hosts fail fast on version mismatch instead of silently degrading ports to `generic`.

### 7.6 UI surface declarations

A set may declare which native UI it needs (the surfaces are defined in §9):

```toml
[ui]
contract = "weave-agent-ui/1"
surfaces = ["transcript", "composer", "decisions", "run_queue", "agent_body"]
controls = ["model_picker", "tool_grants"]
```

- Weave binds each surface to the set's RPC namespace.
- A surface or control kind that this Weave does not implement gets the existing fallback (`render_opaque_fallback`, the unknown-body and unknown-dock fallbacks), and the load report names it. It never fails silently.
- A contract major this Weave does not know is refused at load, as other contracts are.

### 7.7 Acceptance

- Each new frame, manifest key and method has contract text in `weave-contracts/contracts/weave-node/1.4/process.md`, the manifest 1.2 spec and the control draft list, plus a test in `weave-provider` / `weave-control`.
- **A test plugin** in `weave-provider/tests` uses:
  - a service component;
  - a detached compute streaming 10,000 deltas (byte-exact);
  - a control round trip that adds a node and is undoable;
  - an RPC namespace.
- **Concurrent slow query:** two test plugins, A calling B's namespace through its control channel. While B holds a call open for 5 s, A's own namespace still answers, A's detached stream keeps flowing, and document events still arrive. Cancelling the call reaches B as `rpc_cancel`.
- A set that requires a missing set is refused with WL306. After `plugins.ensure` it loads.
- A set declaring an unknown surface loads with the fallback and a named report line.
- **Orphans:** killing `weave-gpui` hard leaves no plugin child running (Windows Job object; Linux `PR_SET_PDEATHSIG` plus stdin EOF). Killing a child mid-`detached` ends that node with `interrupted` after the restart.
- **Compatibility:** a set whose `plugins.json` pairing does not fit this Weave, or another loaded set, is refused with both versions named.

## 8. Silk as a service plugin

### 8.1 Target structure

**Silk repo:**

| Crate or folder | Role |
|---|---|
| `crates/silk-weave` (new) | What is now `weave-silk`'s non-UI half: `kinds.rs` (the 53 kind adapters), `live.rs`, `runtime.rs`, `runtime_cell.rs`, `control.rs` (the `silk.*` handlers), `compiled.rs`. It runs against weave-node 1.4 instead of linking `weave-core`'s engine. It also serves the `weave-agent-ui/1` methods (§9.3), mapping `silk-wire` values to the contract's types. |
| `bins/silk-weave-plugin` (new) | The service executable. It speaks weave-node 1.4: service mode, detached computes, control channel, the `silk` RPC namespace. |
| `plugin/weave-plugin.toml` (new) | publisher `opticswolf`, id `silk`, one process component in `mode = "service"`, `rpc = "silk"`, `calls = ["craie"]`, `requires = ["opticswolf/craie >=0.1", "opticswolf/embroider >=0.1", "opticswolf/bobine >=0.1"]`, and a `[ui]` table (§7.6). Capabilities: workspace filesystem, network (model endpoints), process spawn (`okf serve`, `llama-server`; `craie serve`, `embroider` and the bobine plugin only when standalone), `control` (`read`, `edit`, `node_dev`). |
| `crates/silk-gpui` | Retired once its views are ported to Weave's addons (§9.4). |
| `crates/silk-acp`, `bins/silk-cli` | Unchanged. Silk keeps running without Weave. |

**Weave repo:**
- `crates/weave-silk` is removed, and `apps/weave-gpui` loses the `silk` feature.
- New: `crates/weave-agent-ui`, the native surfaces (§9).
- `Cargo.toml` names no `silk-*` crate. `weave-gpui.exe` links no Silk code at all.

### 8.2 CodeRadar inside Silk

- **Native code toolbox:** Silk's tool registry (`silk-tools`) gets a `code` toolbox: search, explore, callers, callees, affected, smells, dead code, clones, cycles, coupling, annotations, open items, edit history, blame, and dry-run-first mutations. Each tool is one typed `craie.*` call (§10.3). None goes through MCP.
- **Transport, one trait, two implementations:**
  - **Inside Weave:** requests go over Silk's control channel (§7.3), and the host forwards them to the `craie` service child (§7.4). This is the same process that computes Weave's Craie nodes.
  - **Standalone (ACP, CLI):** Silk starts `craie serve --root <repo>` and speaks the same `craie.*` JSON-RPC over stdio.
- **Typed contract:** every mutation takes `session_id` (the conversation id, §3.2) and `dry_run` as parameters. Results are `coderadar::api` rows with `schema_version`.
- **Approval:** mutations go through Silk's existing approval floors before the non-dry-run call is sent.
- **Isolation:** ONNX Runtime, tree-sitter and gix stay in the `craie` process, out of Weave and Silk.
- **Finding the binary standalone:** Silk looks at the plugin install path (`~/.weave/plugins/opticswolf/craie/`). If it isn't there, Silk installs it from the same pinned source list (§7.5).

### 8.3 Steps

1. **Weave:** implement §7.1–§7.6 behind the `WEAVE_CONTRACT_DRAFTS` switch.
2. **Silk:** create `silk-weave` by moving `weave-silk`'s non-UI modules. Replace engine calls with weave-node 1.4 frames:
   - `ContextLiveSink` and `CoalescingDetachedLive` → `display` / `stream` / `detached` frames;
   - graph-authoring tools → control-channel requests.
3. **Silk:** `bins/silk-weave-plugin` and the plugin manifest. Load it with `weave-gpui --plugins <set dir>` next to today's compiled-in Silk, and compare kinds, live output and edits.
4. **Silk:** the `code` toolbox over direct `craie.*` RPC, with both transports.
5. **Weave:** the `weave-agent-ui/1` surfaces (§9). Silk serves the contract.
6. **Weave:**
   - remove the `silk` feature and delete `crates/weave-silk`;
   - update `deny.toml`, `cargo xtask pins` and `packaging/plugins.json`;
   - delete the V6 Silk class table everywhere (clean architecture, no legacy hints). An old class name then fails as an unknown kind:
     - Silk: `LEGACY_V6_CLASSES`, `is_legacy_v6_class` and `legacy_v6_replacement` in `silk-nodes`, with their tests and doc comments;
     - Weave: `LEGACY_V6_SILK_CLASSES`, `WC006` and `KernelClass::LegacyV6Silk` in `weave-dev compile`, with the tests that expect `WC006`. `weave-silk`'s `legacy_v6_*` forwarders go with the crate.
7. **Compiled apps:** `weave-dev compile` copies required plugin sets next to a compiled app (`compiled.rs`'s canvas-free app with Silk).
8. **Release:** Silk 0.7.0 (with the `silk` plugin set), Weave 0.3.0, `craie` 0.1.x. Weave 0.3.0 also carries the `Engine` API break from report 22.

### 8.4 Acceptance

- **Kinds:** every Silk kind that loads in today's compiled-in build loads from the plugin, by kind name and declaration, with documents unchanged.
- **Live output:** a streamed agent run in a node is byte-exact against the in-process path (`tests/throughput.rs` ported).
- **Canvas edits:** an agent's canvas edit is one undo step in Weave.
- **Crash isolation:** killing the plugin process shows a clear state on Silk's nodes and docks, and Weave stays up. Reloading the set restores them from state.
- **Requirement:** without the Craie set, Silk is refused with WL306 and the install instruction. After `plugins.ensure` it loads.
- **One CodeRadar process:** Weave with Silk and CodeRadar loaded runs exactly one `craie` process and no `coderadar mcp` process.
- **Code tools:** Silk's code tools pass parity tests against `coderadar::api`, over both transports.
- **No stall:** a slow `craie.*` call started by Silk does not stall `silk.*` control traffic or `detached` deltas (the §7.7 test, with the real plugins).
- **Build contents:** `cargo tree -p weave-gpui` contains no `silk-*` crate.
- **No rebuild:** Weave builds and runs with no Silk installed. Installing the Silk set (with CodeRadar) adds the full Silk UI without a rebuild.

## 9. Native agent/workbench UI (`weave-agent-ui/1`)

### 9.1 The boundary

- **Silk owns** agent logic, session state in OKFgraph, tool execution and approval policy. It does not ship GPUI code, UI packs or element trees. It declares its surfaces (§7.6) and serves the contract's methods and stream frames.
- **Weave owns** rendering. It implements the surfaces natively with Lace: full GPUI polish, native virtualization, keyboard shortcuts and theme consistency. Every control uses its `lace-widgets` counterpart; the kit is used only where Lace has none.
- The contract's types live in `weave-contracts`, not in `silk-wire`. Silk maps its own `silk-wire` values to them, so Weave never depends on a Silk crate.

### 9.2 Where the code lives (O6)

| Part | Place |
|---|---|
| Generic widgets: virtualized append-only transcript, multi-line composer, list and tree with item actions, decision card, status strip | `lace-widgets` (Lace-gpui repo), so any GPUI app can use them |
| Surface binding: contract types, RPC calls, stream subscription, docks and node bodies | `crates/weave-agent-ui` (Weave), on `weave-gpui-ext`'s `DockExtension`, `BodyRenderer` and `ControlRenderer` |
| Contract text and types | `weave-contracts/contracts/weave-agent-ui/1/` |

### 9.3 Surfaces

The methods are in the declaring set's namespace (for Silk, `silk.prompt.submit` and so on), so a second agent plugin can serve the same contract under its own namespace.

| Surface | What it does | Bound to |
|---|---|---|
| **Streaming transcript** (`transcript`) | Append-only, virtualized transcript with tool-call folding, citations, and markdown and code rendering | `detached` stream deltas (≤ 30 Hz, byte-exact) plus `history.page` for scrollback and `blob.get` for expanded content |
| **Prompt composer** (`composer`) | Multi-line input, submit modes, attachments, command history | `prompt.submit`, `prompt.cancel` |
| **Decision and approval strip** (`decisions`) | Pending approvals; allow, deny and always; diff and dry-run preview | `decision.list`, `decision.resolve`, plus a `decisions` event |
| **Run queue and status dock** (`run_queue`) | Active and queued runs, stop and escalate, access and whitelist toggles | `run.list`, `run.action`, `grant.list`, `grant.set` |
| **Agent node body** (`agent_body`) | Compact live status, latest output, quick actions inside a canvas node | node state plus the node's live handle |
| **Form controls** (`controls`) | Generic controls declared in plugin manifests. They replace the six `x-silk.*` custom renderers. | standard manifest form bindings |

**Large content never rides the RPC by default:**
- `history.page` returns a bounded page: at most 50 entries and 256 KiB per response.
- A tool result or message over 4 KiB arrives as `{preview, size, mime, blob}`, where `preview` is the first 4 KiB as text and `blob` is the BLAKE3 hash (§4.3).
  - OKFgraph stores no preview (§4.5). A helper in `silk-ledger` builds it with `blob_get {hash, offset: 0, len: 4096}`, cuts the text back to the last whole UTF-8 character, and caches it by hash, since blobs never change. One `history.page` makes at most one such call per offloaded entry the first time; after that the cache answers.
- Folded tool calls show the preview. Expanding one calls `blob.get {hash, offset, len}` in chunks of at most 256 KiB, and the view loads more chunks as the user scrolls.
- Live `detached` deltas follow the same rule. A tool result in a live run is sent as a preview plus its hash once stored, not as the full text.
- The view caches fetched chunks per hash and drops them when it scrolls far away.

These map one for one onto what `silk-gpui`'s `SilkUiBackend` serves today (queue items, decisions, grants, build pins, tool catalogs, and the `RunAction` command enum). Silk's port is a re-hosting of that seam, not a new design. CodeRadar's own table and report panels, and any future agent plugin, use the same addons.

### 9.4 Steps

1. Write the `weave-agent-ui/1` contract and its types. Keep it small and generic.
2. Build the generic widgets in `lace-widgets`, then release and pin Lace-gpui in Weave's workspace `Cargo.toml`. Reuse what Lace 0.5 already ships (Weave moves to it on the `lace-0.5` branch first) and build only what is still missing:
   - transcript markdown and code rendering on `lace-markdown-gpui`'s `MarkdownView` (Mordant);
   - Craie's tables and reports, and the run queue, on Lace's lazy item views;
   - numeric displays (stream and metric plots) on `lace-viz`'s `LinePlot`;
   - still to build: the append-only transcript with tool-call folding, the composer and the decision card.
3. Build `crates/weave-agent-ui`. Test it against a fake agent plugin that serves the contract from fixtures; this replaces `FakeBackend`.
4. Silk serves the contract from `silk-weave`. Port `silk-gpui`'s views surface by surface: agent body, prompt composer, decision strip, run queue, access menu, whitelist, stop escalation, docks, and the six `x-silk.*` controls.
5. Compare each surface by hand against today's compiled-in Silk UI before `weave-silk` is deleted (§8.3 step 6).

### 9.5 Acceptance

- Every Silk surface listed above is drawn by `weave-agent-ui` and passes a hand check against the compiled-in UI.
- The fake-plugin tests cover each surface, including the fallback for an unknown surface.
- A 10,000-delta stream renders byte-exact in the transcript view without dropping frames.
- **Large output:** scrolling past a transcript holding a 1 MiB tool result moves only its 4 KiB preview over the RPC. Expanding it fetches the rest in chunks, byte-exact.

## 10. The general plugin repo: Craie and `embroider`

### 10.1 Repo

One repo for Weave's own plugins (D10, O1: `opticsWolf/weave-plugins`), licensed AGPL-3.0-only:
- **Layout:** a Cargo workspace, one directory per plugin set: `plugins/craie/`, `plugins/embroider/` and `plugins/bobine/`, each with its `weave-plugin.toml`, binary crate and tests. Shared code (handler-table scaffolding, contract generation, release scripts) lives in `crates/`.
- **License:** the plugins link Weave's `weave-node` SDK (AGPL-3.0-only). CodeRadar (MIT) and embroider may be linked into them, but the plugins can't live in those repos without mixing licenses.
- **Build isolation:** the heavy dependencies (tree-sitter and gix for Craie, ONNX Runtime for `embroider`) stay out of Weave's and Silk's builds, dependency bans and pin checks. Inside the repo, `cargo deny` allows `ort` only in `embroider` and `bobine` (D11).
- **Dependencies:** Craie takes `coderadar` from crates.io with `--no-default-features --features watcher` (no `embed`: embeddings go over the HTTP lane, §6). `embroider` takes `embroider` (`runtime`); the bobine plugin takes `bobine`. All take `weave-node` from Weave by Git tag.
- **CI:** one workflow, with jobs per plugin filtered by path, so a Craie change does not rebuild ONNX Runtime.
- **Releases:** one tag per plugin and version (`craie-v0.1.0`, `embroider-v0.1.0`), each with per-platform binaries and SHA-256s for `packaging/plugins.json` and for its manifest's artefact digests. Plugins release independently.

### 10.2 One binary, two modes, one RPC

| Mode | Started by | Speaks | Gives |
|---|---|---|---|
| `craie --weave-node` | Weave's plugin host (`mode = "service"`, `rpc = "craie"`) | weave-node 1.4 | node kinds (below) **and** the `craie.*` methods for Silk and UI panels |
| `craie serve --root <repo>` | standalone Silk (ACP, CLI) | the same `craie.*` JSON-RPC over stdio | the methods, with no Weave |

Both modes share one handler table, so they cannot drift.

**Several repos:** the service keeps one loaded `Project` per root. Every method takes `root`. Projects load on first use, and unused ones are dropped after an idle time (default 10 min). CodeRadar's cache (`.coderadar/cache/graph.bin`) keeps reloads fast.

**Eviction must not race with work:**
- Each `Project` sits in the registry behind a handle that counts its users. Every RPC, node compute, reindex and mutation holds a handle for as long as it runs.
- The registry evicts a project only when it can take the registry lock **and** the user count is zero **and** the project's write lock is free. If any of these fails, it skips that project and tries again on the next sweep.
- A request that arrives during eviction waits on the registry lock and then loads a fresh `Project`. It never sees a half-dropped one.
- Watchers are stopped and pending provenance writes are flushed before the project is dropped.

**Code-database lease:**
- The `Project` holds the lease on its repo's code database, renewing it every 20 s while loaded.
- Eviction releases the lease explicitly. The repo's `okf serve` then exits after its `--idle-exit` unless another client, such as the `coderadar` CLI, holds a lease.
- A crashed service stops renewing, so its leases expire within 60 s (§3.5).
- The next use finds the server again through discovery, or starts one.

### 10.3 The `craie.*` RPC

- One method per `coderadar::api` function: `craie.search`, `craie.explore`, `craie.callers`, `craie.callees`, `craie.affected`, `craie.smells`, `craie.dead_code`, `craie.clones`, `craie.cycles`, `craie.coupling`, `craie.annotations`, `craie.open_items`, `craie.history`, `craie.blame`, the mutations, `craie.status` and `craie.reindex`.
- Params and results are the `coderadar::api` serde types (§6). Rows carry `schema_version`. Mutations take `session_id` and `dry_run`.
- The method list and a JSON Schema per method are written into the repo as `contract/craie-rpc-1.json`, generated from the types. Silk's toolbox and the parity tests read it.
- Reads run concurrently. Mutations and reindexes are serialized per project. A long reindex reports `progress` and can be cancelled with `rpc_cancel`.

### 10.4 Node kinds

| Kind | What it does |
|---|---|
| `craie.project` | resident: a repo, its index status and freshness |
| `craie.search`, `craie.explore` | find symbols and code |
| `craie.callers`, `craie.affected` | call graph and blast radius |
| `craie.smells`, `craie.dead_code`, `craie.clones` | quality reports, as tables |
| `craie.cycles`, `craie.coupling` | the reports that replace Weave's `tools/coderadar/spaghetti.py` |
| `craie.annotations`, `craie.history` | annotations, open items, edit history, blame |

The kinds call the same handlers as the RPC methods.

### 10.5 Acceptance

- The set loads in `weave-gpui --plugins` with no Silk, and the kinds compute against the Weave repo.
- `craie.*` results match `coderadar::api` called in-process, in both modes, for every method.
- A slow `craie.reindex` does not block concurrent reads on the same project.
- **Eviction under load:** with the idle time set to 0, a loop of reads and a reindex on one root, plus a sweep every 10 ms, never fails a request and never evicts a project that has work in flight. Afterwards the code database's lease is released.
- With `embroider` installed, `craie.search` with semantic ranking uses it over HTTP; `cargo tree` for Craie shows no `ort` or `embroider` runtime.
- Release `craie-v0.1.0` with Windows, Linux and macOS binaries and SHA-256s.

### 10.6 `embroider`: the shared inference host (milestone M4a)

What moves: Silk's `bins/silk-onnx-serve` (its HTTP routes, model registry and load/unload admin) becomes `plugins/embroider` in the general repo; its converter route goes to the bobine plugin (§10.7). Silk deletes the binary and keeps only embroider's registry (no `runtime`) for listing models.

| Mode | Started by | Gives |
|---|---|---|
| `embroider --weave-node` | Weave's plugin host (`mode = "service"`) | the HTTP model wire on a loopback port, published to the sets that require it |
| `embroider --listen <addr>` | standalone Silk or `craie serve` | the same wire, with no Weave |

- **Wire:** unchanged from `silk-onnx-serve`: `GET /health`, `GET /v1/models`, `POST /v1/embeddings`, `POST /v1/images/embeddings`, `POST /v1/rerank`, plus the admin routes. Per D13 (2026-12-22), admin routes are open on loopback (`127.0.0.1` / `::1`) so Silk, Brocart and Craie can share one host without token lock-out, while `--token-stdin` is mandatory on non-loopback binds and `POST /admin/shutdown` returns `403` in `--weave-node` service mode. The converter route leaves (§10.7).
- **Finding it:** under Weave, the host passes the service's address to sets that require it (a weave-node 1.4 hello field or a `control` call; settled in M4a). Standalone clients look for a running one through a discovery file in the user's state directory, and start one if there is none; a second start finds the first and exits.
- **Models:** loaded on first request and unloaded after an idle time in both standalone and `--weave-node` service mode (D13), so a loaded set with no model in use costs one small process. Both Craie and Silk name the model by its embroider id; a request for a different model than the one Brocart's vectors were built with is refused by the client (CodeRadar's pin check), not silently mixed.
- **ONNX Runtime:** shipped once, inside this plugin's archive, loaded with `load-dynamic`. GPU execution providers are per-platform archive variants, not separate plugins.

Acceptance:
- Silk's existing `silk-onnx-serve` tests pass against `embroider`, unchanged except for the binary name.
- Weave with Craie and Silk loaded runs one `embroider` process, and an embedding requested by both loads the model once.
- `cargo tree` shows `ort` in no crate of Weave, Silk or Craie.
- Release `embroider-v0.1.0` with Windows, Linux and macOS archives and SHA-256s.

### 10.7 bobine: the document converter plugin (milestone M4a)

bobine (PDF and document conversion, ONNX layout models) leaves `silk-onnx-serve` and becomes its own plugin set, `plugins/bobine/`:
- **Service mode** under Weave, and `--listen <addr>` standalone, like `embroider`. Its wire is the converter route `silk-onnx-serve` serves today, unchanged, so Silk's converter client only changes the address it calls.
- **Node kinds:** a convert node (document in, Markdown and assets out), so conversion is usable in Weave without Silk.
- **ONNX Runtime:** not shipped again. The plugin requires `opticswolf/embroider` and loads the library from that plugin's install directory (`ORT_DYLIB_PATH`). Both pin the same `ort`; a mismatch is refused at load through the pairing check (§7.5).
- **Silk** requires `opticswolf/bobine` for its document tools.

Acceptance:
- Silk's existing converter tests pass against the bobine plugin.
- Weave with bobine and `embroider` installed has one ONNX Runtime library on disk.
- Release `bobine-v0.1.0` (plugin tag; the `bobine` crate keeps its own versions) with Windows, Linux and macOS archives and SHA-256s.

### 10.8 Brocart: the knowledge-graph plugin (milestone M4b, D12)

The full OKFgraph server becomes a plugin set, `plugins/brocart/` (plugin id `opticswolf/brocart`, namespace `brocart.*`), on the Craie pattern (§10.2):
- **Modes:** service mode under Weave, and `--listen <addr>` standalone with the same discovery file as the other plugins, so Silk, Craie, the `okf` CLI and IDEs find one running owner per graph. It owns one `okf serve`-equivalent server per open graph (locks, leases and `--idle-exit` as today).
- **Embeddings through `embroider`:** the plugin builds `okfgraph` without its in-process ONNX Runtime and sends embedding, image-embedding and rerank requests to `embroider` (`requires opticswolf/embroider`). That needs an OKFgraph change: an embedding backend that calls an OpenAI-style HTTP endpoint, selected per graph, with the graph's embedding-space pin checked against the model `embroider` reports. Graphs keep their pinned model; a mismatch is refused, never re-embedded silently.
- **Node kinds** (written on `weave-declaration-2`, after D1): the Brocart nodes that live in Silk today (search, ingest/import, concept and chunk views, re-embed), moved out of Silk with their kind names under `brocart.*`. Silk keeps its agent tools and calls the plugin over RPC (`brocart.*`), as it calls `craie.*`.
- **Not in scope:** the session database. That stays with Silk and Canette (§4.6, D12).
- **Silk** requires `opticswolf/brocart` for its knowledge tools; `crates/silk-okf` keeps only the client half.

Acceptance:
- One Brocart process per Weave session serves every open graph; Silk and Craie attach to it, and a second start finds the first.
- `cargo tree` for the plugin shows no `ort`; embeddings for a graph come from `embroider`, and the vectors match OKFgraph's in-process embeddings for the same model within tolerance.
- The moved node kinds pass their `-2` examples (D2) and Silk's knowledge tools pass against the plugin.
- Release `brocart-v0.1.0` with Windows, Linux and macOS zip archives and SHA-256s.

As built (2026-12-22):
- **OKFgraph:** `v0.21.2` tagged on `main` with the HTTP embedding backend (`http-embed` feature, zero `ort`); follow-up hardening and polish landed on `dev_weave` (`52c7e80`), so M8 will release **OKFgraph 0.21.3**.
- **Brocart** (`weave-plugins` `main` @ `0f3dba2`): targets `weave-plugin 1.3` and `weave-node 2.0`, declares `[[port_type]]` `okf_graph` (D14), uses `POST /admin/load` / `POST /admin/unload` with refcounted view pins released on graph close (D13), and shares common service/admin/discovery plumbing in `plugin-common`.
- **Silk** (`dev_okfgraph` @ `be0f2b2`): `SilkRuntime` owns and shuts down the `Brocart` client, and `silk.okf_tools` wires `agent::knowledge_tools` through it in both agent and orchestrator runs (correcting the earlier M4b report where Brocart was only exercised by the gated live test).
- **Catalog:** `Weave/packaging/plugins.json` still lists `embroider` and `bobine` 0.1.0 on `weave-node 1.4`; updating it with `brocart 0.1.0` and new zip SHA-256 digests waits for the M8 release tags.

## 11. Dependency refresh (milestone M0, started)

| Item | State |
|---|---|
| Branches `dev_okfgraph` in Weave and Silk, from `dev_rustify` | created and pushed |
| Silk: `okfgraph` 0.18.1 → 0.19.0 (`client`) | in `Cargo.toml` and `Cargo.lock` |
| Silk: `embroider` =0.16.1 → =0.17.1 | in `Cargo.toml` and `Cargo.lock` |
| Silk: `bobine` 0.10 → 0.13 | in `Cargo.toml` and `Cargo.lock` |
| `cargo check -p silk-okf -p silk-onnx-serve` | done: both compile. `convert.rs` builds bobine's `ProgressHooks` with its builder (`#[non_exhaustive]` since bobine 0.11). |
| Silk `cargo xtask pins` | done: passes, including against OKFgraph 0.19.0's manifest (`ort` 2.0.0-rc.13 on both sides). The stale "embroider 0.16" reason text is updated; the unit-test fixtures keep their sample versions, which are only parser input (10/10 pass). |
| `spaghetti.py` reads `schema_version` | done: rows stamped with an unknown version are refused as drift (exit 2); unstamped rows from older CodeRadar are accepted. Self-test covers both queries. |
| Weave CI: CodeRadar 0.17.1 in `structural-gates` | done: installs `coderadar-rs==0.17.1`, indexes, and runs `spaghetti.py --gate --baseline tools/coderadar/spaghetti_baseline.json`. |
| Baseline | done: `spaghetti_baseline.json` lists today's 9 prod god classes (`WeaveWindow`, `Document`, `InspectorPanel`, `DockHost`, `Engine`, `Server`, `Array`, `Bindings`, `WasmBackend`) and 2 file cycles (`weave-gpui`: `app_shell`/`edit_buffer`/`file`/`lib`/`title`; `weave-core`: `engine/effects` ↔ `engine/eval`). It may only shrink: a new finding fails, and so does a fixed one still listed (rewrite with `--write-baseline`). |

`spaghetti.py`'s hand-rolled cycle and hub parts can then defer to `coderadar cycles` / `coupling`. They go away entirely once Craie's kinds exist.

## 12. Order of work

| Milestone | Repo(s) | Content | Needs |
|---|---|---|---|
| **M0** | Silk, Weave | dependency refresh (§11) | — |
| **M1** | OKFgraph | schema v12 and session ops, including ranged `blob_get` and `history_reap`; latency bar met; release 0.20.0 (§4) | — |
| **M1b** | OKFgraph, Silk | Canette: the lean `canette` binary and `okf serve --mode session`; release 0.21.0; Silk's `SessionStore` prefers it (§4.6). Done 2026-12-21 | M1, M2 |
| **M2** | Silk, Weave | session store on OKFgraph; Macrame removed (§5). Works with today's compiled-in Silk. | M1 |
| **M3** | CodeRadar | features, library API, serde types, concurrency; released 0.18.0, then 0.19.0 with multi-project engines (on crates.io 2026-12-21) (§6) | — |
| **M4a** | weave-plugins, Silk | create the general plugin repo (§10.1); split `silk-onnx-serve` into `embroider` (§10.6) and the bobine plugin (§10.7), both with service and standalone modes and discovery; Silk drops the binary; release both. Repo, both plugins and the Silk side done 2026-12-21; releases wait on zip archives for every platform (Weave's installer unpacks zip only) | M5 |
| **M4** | weave-plugins (Craie) | Craie v0.1.0 in the general repo: service mode, `rpc = "craie"`, standalone `serve` mode, node kinds, embeddings over `embroider`; CodeRadar multi-project steps 5–6; no MCP (§10). Easier after 2026-12-22 fixes: MCP `plugin_tool` preserves underscore RPC names (`craie.dead_code`), shared `embroider` works on loopback (D13), and `plugin-common` carries shared service/admin/discovery plumbing | M3 (CodeRadar 0.19), M4a, M5 |
| **M4b** | weave-plugins (Brocart), OKFgraph, Silk | Brocart v0.1.0: the knowledge-graph plugin with embeddings over `embroider` (`http-embed` in OKFgraph 0.21.2 + `dev_weave` fixes for 0.21.3), Brocart node kinds on `weave-declaration-2` / `weave-plugin 1.3` (`okf_graph` port type, D14), Silk runtime and knowledge tools wired over RPC (§10.8, D12, D13). **Done 2026-12-22** (catalog entry and zip hashes wait for M8 release tags) | M4a, M5, D1 |
| **M5** | Weave | plugin host: service mode, detached computes, control channel, asynchronous plugin-to-plugin RPC routing, provisioning with compatibility pairings, UI surface declarations, orphan-free children (§7, §3.5). **Done**; hardened 2026-12-22 (non-blocking cancel queue, multi-slot pending exchanges, safe `swap` pause/resume, bounded worker pools with FIFO events, explicit `"error": null` handling, MCP underscore routing) | — |
| **M6** | Weave, Lace-gpui | `weave-agent-ui/1` contract, generic Lace widgets, `crates/weave-agent-ui` with a fake-plugin test (§9.1–§9.4 steps 1–3). **Done 2026-12-22** | M5 |
| **M7** | Silk, Weave | `silk-weave` and `silk-weave-plugin`, the `code` toolbox over direct RPC, Silk serving `weave-agent-ui/1`, `crates/weave-silk` removed (now port-type safe via D14), the V6 Silk class tables and `WC006` deleted (§8, §9.4 steps 4–5). **Done 2026-12-22**: Weave links no silk-* crate; `weave-dev compile --target app` carries the required plugin sets to `plugins/` beside the app; the host knows the native `weave-agent-ui/1` surfaces, so only unknown ones are WL328 fallbacks | M1b, M2, M4, M4a, M5, M6 |
| **M8** | all | releases: OKFgraph 0.21.3, Silk 0.7.0 (0.6.0 shipped M2's session store), Weave 0.3.0, craie 0.1.x, embroider 0.2.x, bobine 0.2.x, brocart 0.1.0 (`weave-plugin 1.3`), with `packaging/plugins.json` pairing them (updated off `weave-node 1.4` with real zip SHA-256 digests) and its consistency check green in the Weave, Silk and weave-plugins CI (§7.5). **Weave 0.3.0 done 2026-12-22 (Wave 2):** version bumped, `lace-gpui`/`lace-widgets` repinned to `v0.5.1`, tests green, merged to `main` and tagged `v0.3.0`; it carries `weave-declaration 2.0`, `weave-node 2.0`, `weave-plugin 1.3` (`[[port_type]]` + `dirpath_list`), `weave-control 1.1` draft (`kind.describe`, `kind.preview`, `types.describe`), `weave-lint` docs/examples gates (75 declarations, zero baseline gaps), M5 hardening, `weave-agent-ui 1.0-draft` and the M7 Silk decoupling (`crates/weave-silk`/`WC006`/V6 class table removed; `--target app` bundles required plugin sets with SHA-256). Remaining: other repo release tags and the `packaging/plugins.json` catalog update with real zip SHA-256 digests | M7 |

Dropped from the first version of this plan: the stage-1 `silk-weave-ui` pack, the stage-2 `weave-ui 1` declarative protocol, and the old M8/M9.

**What can run in parallel:**
- M1 → M2 → M1b (session data, then the lean server);
- M3 (CodeRadar library);
- M5 → M6 (plugin host, then native UI).

M4a and M4 join the CodeRadar and plugin-host tracks once M3 and M5 are done; M4a goes first, because Craie's embeddings and Silk's model calls both run through it. Everything meets at M7.

**Process rules** (carried over from the review series):
- each milestone lands on its repo's dev branch with targeted tests only;
- releases are tagged on `main` after a fast-forward, and only on green CI;
- ~~Weave's CI must be unblocked first~~ Resolved 2026-12-21: the repo is public, so the billing refusals (report 21 N26, report 22) no longer apply.

## 13. Risks

| Risk | Mitigation |
|---|---|
| **Saving each chat message is now an HTTP call to `okf serve`, not an in-process write.** | It's loopback with a batch append and one transaction per turn. M1 has a pass bar (p95 < 5 ms) and a stop line (p95 > 20 ms) before Silk depends on it (§4.4). |
| **A hard crash leaves runs "running", claims held, or a lock behind.** | OS file locks, 60 s leases and checked discovery free the database. `history_reap` marks the runs `interrupted` and releases their claims. Children die with their host (§3.5). |
| **Idle eviction in `craie` drops a project with work in flight.** | Counted handles plus the write lock gate eviction, and eviction releases the code-database lease explicitly (§10.2). |
| **Large tool output floods the UI RPC.** | Pages are bounded, large content arrives as preview plus hash, and the rest is fetched in chunks (§9.3). |
| **A version mismatch between Weave, Silk and `craie` goes unnoticed.** | Pairings in `plugins.json`, checked by `plugins.ensure`, at load and in CI (§7.5). |
| **Ladybug's full-text search and `BLOB` performance for transcripts are unknown.** | Measure in M1. The blob fallback to content-addressed files is internal to OKFgraph. |
| **Plugin-to-plugin RPC (`silk` → host → `craie`) deadlocks or stalls the host's pipe reader.** | The reader only parses and hands off; every forwarded call is its own task with a timeout and `rpc_cancel` (§7.4). The concurrent slow-query test is part of M5 (§7.7) and is repeated with the real plugins in M7 (§8.4). |
| **A new Silk UI control needs a Weave change.** | Accepted (D7). Keep `weave-agent-ui/1` small and generic; an older Weave shows the fallback and names the missing surface (§7.6). |
| **Native surfaces lose polish compared with `silk-gpui`'s custom views.** | Port view by view and compare by hand against the compiled-in UI before `weave-silk` is deleted (§9.4 step 5). Add generic widgets to Lace instead of special cases. |
| **Standalone and Weave-hosted Silk diverge in how they call CodeRadar.** | One `craie.*` schema, generated from `coderadar::api` types, and one handler table in `craie` for both modes (§10.2, §10.3). Parity tests run over both transports. |
| **More processes per window** (§3.4) | Leases and `--idle-exit`. One CodeRadar process instead of two. A multi-database owner is a later option. |
| **Five contracts to version** (weave-node, weave-control, `weave-agent-ui`, `okf-ops`, `craie-rpc`) | Every contract keeps the existing rules: a minor only adds, and a major is refused at handshake. Each plugin names the revisions it was built against, and `plugins.json` records the pairings (§7.5). |
| **Canvas-editing tools get slower over the control channel** | They are one JSON-RPC each, and batch where an agent makes many edits. Measure in M7 against the in-process path. |

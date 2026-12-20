# OKFgraph (Brocart) session store, Reticule (CodeRadar plugin), and Silk as a plugin

*Written 2026-12-20 on branch `dev_okfgraph` (Weave and Silk, both from `dev_rustify`).*
*Revised 2026-12-20: the amendment "Direct CodeRadar RPC & native agent/workbench UI" is folded in. MCP is no longer used between Weave, Silk and CodeRadar. Silk becomes a plugin in one stage, and Weave draws its UI natively.*
*Revised again 2026-12-20 after review. Added: crash recovery (§3.5), the M1 latency bar (§4.4), compatibility pairings (§7.5), CodeRadar project eviction and leases (§10.2), and large content in the UI (§9.3).*
*Names (D8): OKFgraph is Brocart and the CodeRadar plugin is Reticule in anything a Weave user sees.*

| Repo | Base for this plan |
|---|---|
| Weave | `dev_rustify` @ `c11412a` (version 0.2.6) |
| Silk | `dev_rustify` @ `09e956a` (v0.5.6) |
| OKFgraph | 0.19.0 |
| CodeRadar | 0.17.1 |
| embroider | 0.17.1 |
| bobine | 0.13.0 |
| Lace-gpui (`lace-gpui`, `lace-widgets`) | v0.0.12 |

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
   - **One** CodeRadar process serves Weave's nodes and Silk's code tools alike, over a typed `reticule.*` RPC. There is no MCP between Weave, Silk and CodeRadar.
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
| D5 | **CodeRadar ships as one Weave service plugin, `reticule`,** owning the `reticule` RPC namespace (`mode = "service"`, `rpc = "reticule"`). Weave's Reticule nodes compute on it over weave-node 1.4. Silk calls `reticule.*` directly through the host's control channel (§7.3, §7.4). Standalone Silk (ACP, CLI) starts the same binary in `serve` mode and speaks the same RPC (§10.2). **MCP is not used between Weave, Silk and CodeRadar.** CodeRadar's own MCP server stays in the `coderadar` crate for outside clients such as IDEs. Silk's plugin manifest requires `reticule`. |
| D6 | **Silk becomes a Weave runtime plugin in one stage** (§8). It ships no GPUI code, no UI pack and no declarative element tree. It declares the surfaces and controls it needs, and serves a small versioned agent/workbench contract, `weave-agent-ui/1`. Weave implements those surfaces natively as generic addons (§9). The earlier two-stage path (a compiled-in UI pack, then a declarative `weave-ui 1` protocol) is dropped. |
| D7 | **All of OKFgraph, CodeRadar, embroider, bobine, Lace-gpui, Weave and Silk are ours** and change as this plan needs. OKFgraph's schema grows to v12 for the session data (§4). A new Silk UI control may need a Weave change; that is accepted. |
| D8 | **Surface names.** In anything a Weave user sees (plugin ids, node kinds, RPC namespaces, UI labels, docs), OKFgraph is **Brocart** and the CodeRadar plugin is **Reticule** (repo `opticsWolf/Reticule`, plugin id `opticswolf/reticule`, namespace `reticule.*`). Internals keep their names: the `okfgraph` and `coderadar` crates, `okf serve`, the `okf-ops/1` contract, `coderadar::api`. |

**Open questions:**

| # | Question | Proposal |
|---|---|---|
| O1 | Repo `opticsWolf/Reticule` (name decided, D8): public or private? | Public, like CodeRadar. Created when M4 starts. |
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
| **Knowledge graph(s)** (shown in Weave as Brocart graphs) | wherever the user puts them (default `.okfgraph/okfgraph.db`) | `okf serve` (unchanged) | concepts, chunks, images, embeddings | Silk's Brocart nodes and tools; the `okf` CLI; IDEs |
| **Code** | the repo's CodeRadar database | `okf serve`, started by CodeRadar | annotations, comments, edit history (provenance chain), optional code-entity vectors | the `reticule` plugin |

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
| Reticule plugin service (`reticule --weave-node`) | while the Reticule set is loaded. One process serves Weave's nodes and Silk's code tools. |
| `okf serve` for the session | while a chat is open |
| `okf serve` for the code database | while a CodeRadar op needs it |
| `okf serve` per knowledge graph in use | while that graph is in use |
| `silk-onnx-serve`, `llama-server` | optional model hosts, as today |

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
| Features | `python` (pyo3 + `extension-module`), `embed` (embroider, ort), `cli`, `mcp`. The default keeps today's product: all four on. `reticule` builds with `--no-default-features --features embed`. |
| Library API | `coderadar::api`: `Project::open(root, config)` and typed functions for the 33 shared ops plus `cycles` and `coupling`, returning the same rows as the JSON output (with `schema_version`). The CLI, MCP and Python front ends become thin layers over it, and `reticule`'s RPC is another one. |
| Serde types | Every `coderadar::api` param and row type derives `Serialize`/`Deserialize`, so the `reticule.*` RPC (§10.3) is the API's types on the wire, not a second schema. |
| Session id and dry run | Mutations take the caller's `session_id` and `dry_run` as typed parameters. `session_id` flows into `provenance_record_edit`; Silk passes its conversation id. |
| Concurrency | `Project` is shareable across threads: reads run concurrently, mutations and reindexes are serialized per project. A long read never blocks another read. |
| External embeddings | An embedding lane over HTTP (`/v1/embeddings`), so a CodeRadar process can use Silk's `silk-onnx-serve` instead of loading its own model. |

**Acceptance:**
- `cargo build -p coderadar --no-default-features --features embed` links into a plain binary with no pyo3.
- CLI, MCP and Python parity suites pass unchanged.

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
- **Calls into other plugins:** a `control` request whose method is in another set's RPC namespace (for Silk, `reticule.*`) is forwarded to that set's service child (§7.4). The caller must list the namespace in its manifest (`[plugin] calls = ["reticule"]`); an unlisted namespace is refused.
- **Events:** a subscription method streams document events (node added or removed, run state) to the child.
- **Grants:** `control` is a capability with scopes (`read`, `edit`, `node_dev`), granted like the existing ones. A refusal refuses the set, as today.

### 7.4 Plugin RPC namespaces and asynchronous routing

A set may claim one RPC namespace (`[plugin] rpc = "silk"`, `rpc = "reticule"`). Two sets claiming the same namespace is a load error.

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
- A slow `reticule.*` call therefore never holds up `silk.*` control traffic, document events or `detached` stream frames.
- The child side has the same duty: a service child must accept new frames while earlier RPCs run. The weave-node SDK provides this, so a plugin writes handlers, not a frame loop.

### 7.5 Requirements and provisioning

`[plugin] requires` and rule WL306 already exist. What's new is installation:
- **A pinned source list:** `packaging/plugins.json`, in the style of `packaging/sidecars.json`. It holds first-party sets by id, version, per-platform URL and SHA-256.
- **Commands:**
  - `weave-control plugins.install <id>` installs a set to `~/.weave/plugins/<publisher>/<id>/` after checking its digest;
  - `plugins.ensure` installs every missing set a loading set requires.
- **The installer** bundles the sets that the Weave+Silk distribution ships (D5, O2). A dev build installs missing ones on first use.
- **Missing and can't install:** the set that needs it is refused, and the report says what's missing and how to install it (D4's rule applied to plugins).

**Compatibility, checked rather than assumed.** There are five versioned contracts (weave-node, weave-control, `weave-agent-ui`, `okf-ops`, `reticule-rpc`), so every entry in `packaging/plugins.json` carries its pairing:

```json
{ "id": "opticswolf/silk", "version": "0.6.0",
  "weave": ">=0.3,<0.4",
  "contracts": { "weave-node": "1.4", "weave-control": "1", "weave-agent-ui": "1", "okf-ops": "1" },
  "requires": { "opticswolf/reticule": ">=0.1,<0.2" },
  "calls":    { "reticule-rpc": "1" } }
```

- **`plugins.ensure`** picks the newest version that fits this Weave and every other loaded set. When none fits, it refuses and names the conflict.
- **At load**, the host checks the same pairing against the manifest and the handshake. A mismatch is a load error naming both versions, never a silent downgrade.
- **CI** (in Weave, Silk and `reticule`) checks that `plugins.json` is consistent: every `requires` resolves, and every `calls` contract is served by a version in range. The docs get a generated table of which `reticule` pairs with which Silk and Weave release.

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
| `plugin/weave-plugin.toml` (new) | publisher `opticswolf`, id `silk`, one process component in `mode = "service"`, `rpc = "silk"`, `calls = ["reticule"]`, `requires = ["opticswolf/reticule >=0.1"]`, and a `[ui]` table (§7.6). Capabilities: workspace filesystem, network (model endpoints), process spawn (`okf serve`, `llama-server`, `silk-onnx-serve`; `reticule serve` only when standalone), `control` (`read`, `edit`, `node_dev`). |
| `crates/silk-gpui` | Retired once its views are ported to Weave's addons (§9.4). |
| `crates/silk-acp`, `bins/silk-cli` | Unchanged. Silk keeps running without Weave. |

**Weave repo:**
- `crates/weave-silk` is removed, and `apps/weave-gpui` loses the `silk` feature.
- New: `crates/weave-agent-ui`, the native surfaces (§9).
- `Cargo.toml` names no `silk-*` crate. `weave-gpui.exe` links no Silk code at all.

### 8.2 CodeRadar inside Silk

- **Native code toolbox:** Silk's tool registry (`silk-tools`) gets a `code` toolbox: search, explore, callers, callees, affected, smells, dead code, clones, cycles, coupling, annotations, open items, edit history, blame, and dry-run-first mutations. Each tool is one typed `reticule.*` call (§10.3). None goes through MCP.
- **Transport, one trait, two implementations:**
  - **Inside Weave:** requests go over Silk's control channel (§7.3), and the host forwards them to the `reticule` service child (§7.4). This is the same process that computes Weave's Reticule nodes.
  - **Standalone (ACP, CLI):** Silk starts `reticule serve --root <repo>` and speaks the same `reticule.*` JSON-RPC over stdio.
- **Typed contract:** every mutation takes `session_id` (the conversation id, §3.2) and `dry_run` as parameters. Results are `coderadar::api` rows with `schema_version`.
- **Approval:** mutations go through Silk's existing approval floors before the non-dry-run call is sent.
- **Isolation:** ONNX Runtime, tree-sitter and gix stay in the `reticule` process, out of Weave and Silk.
- **Finding the binary standalone:** Silk looks at the plugin install path (`~/.weave/plugins/opticswolf/reticule/`). If it isn't there, Silk installs it from the same pinned source list (§7.5).

### 8.3 Steps

1. **Weave:** implement §7.1–§7.6 behind the `WEAVE_CONTRACT_DRAFTS` switch.
2. **Silk:** create `silk-weave` by moving `weave-silk`'s non-UI modules. Replace engine calls with weave-node 1.4 frames:
   - `ContextLiveSink` and `CoalescingDetachedLive` → `display` / `stream` / `detached` frames;
   - graph-authoring tools → control-channel requests.
3. **Silk:** `bins/silk-weave-plugin` and the plugin manifest. Load it with `weave-gpui --plugins <set dir>` next to today's compiled-in Silk, and compare kinds, live output and edits.
4. **Silk:** the `code` toolbox over direct `reticule.*` RPC, with both transports.
5. **Weave:** the `weave-agent-ui/1` surfaces (§9). Silk serves the contract.
6. **Weave:**
   - remove the `silk` feature and delete `crates/weave-silk`;
   - update `deny.toml`, `cargo xtask pins` and `packaging/plugins.json`.
7. **Compiled apps:** `weave-dev compile` copies required plugin sets next to a compiled app (`compiled.rs`'s canvas-free app with Silk).
8. **Release:** Silk 0.6.0 (with the `silk` plugin set), Weave 0.3.0, `reticule` 0.1.x. Weave 0.3.0 also carries the `Engine` API break from report 22.

### 8.4 Acceptance

- **Kinds:** every Silk kind that loads in today's compiled-in build loads from the plugin, by kind name and declaration, with documents unchanged.
- **Live output:** a streamed agent run in a node is byte-exact against the in-process path (`tests/throughput.rs` ported).
- **Canvas edits:** an agent's canvas edit is one undo step in Weave.
- **Crash isolation:** killing the plugin process shows a clear state on Silk's nodes and docks, and Weave stays up. Reloading the set restores them from state.
- **Requirement:** without the Reticule set, Silk is refused with WL306 and the install instruction. After `plugins.ensure` it loads.
- **One CodeRadar process:** Weave with Silk and CodeRadar loaded runs exactly one `reticule` process and no `coderadar mcp` process.
- **Code tools:** Silk's code tools pass parity tests against `coderadar::api`, over both transports.
- **No stall:** a slow `reticule.*` call started by Silk does not stall `silk.*` control traffic or `detached` deltas (the §7.7 test, with the real plugins).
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
2. Build the generic widgets in `lace-widgets`, then release and pin Lace-gpui in Weave's workspace `Cargo.toml`.
3. Build `crates/weave-agent-ui`. Test it against a fake agent plugin that serves the contract from fixtures; this replaces `FakeBackend`.
4. Silk serves the contract from `silk-weave`. Port `silk-gpui`'s views surface by surface: agent body, prompt composer, decision strip, run queue, access menu, whitelist, stop escalation, docks, and the six `x-silk.*` controls.
5. Compare each surface by hand against today's compiled-in Silk UI before `weave-silk` is deleted (§8.3 step 6).

### 9.5 Acceptance

- Every Silk surface listed above is drawn by `weave-agent-ui` and passes a hand check against the compiled-in UI.
- The fake-plugin tests cover each surface, including the fallback for an unknown surface.
- A 10,000-delta stream renders byte-exact in the transcript view without dropping frames.
- **Large output:** scrolling past a transcript holding a 1 MiB tool result moves only its 4 KiB preview over the RPC. Expanding it fetches the rest in chunks, byte-exact.

## 10. Reticule: the CodeRadar plugin (`opticsWolf/Reticule`)

### 10.1 Repo

A new repo (O1), licensed AGPL-3.0-only:
- **License:** it links Weave's `weave-node` SDK (AGPL-3.0-only). CodeRadar is MIT and may be linked into it, but the plugin can't live in CodeRadar's MIT repo without mixing licenses.
- **Build isolation:** its heavy dependencies (ONNX Runtime, tree-sitter, gix) stay out of Weave's and Silk's builds, dependency bans and pin checks.
- **Dependencies:** `coderadar` from crates.io (`--no-default-features --features embed`, §6); `weave-node` from Weave by Git tag.
- **Releases:** its own tags, with per-platform binaries and SHA-256s for `packaging/plugins.json` and for its manifest's artefact digests.

### 10.2 One binary, two modes, one RPC

| Mode | Started by | Speaks | Gives |
|---|---|---|---|
| `reticule --weave-node` | Weave's plugin host (`mode = "service"`, `rpc = "reticule"`) | weave-node 1.4 | node kinds (below) **and** the `reticule.*` methods for Silk and UI panels |
| `reticule serve --root <repo>` | standalone Silk (ACP, CLI) | the same `reticule.*` JSON-RPC over stdio | the methods, with no Weave |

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

### 10.3 The `reticule.*` RPC

- One method per `coderadar::api` function: `reticule.search`, `reticule.explore`, `reticule.callers`, `reticule.callees`, `reticule.affected`, `reticule.smells`, `reticule.dead_code`, `reticule.clones`, `reticule.cycles`, `reticule.coupling`, `reticule.annotations`, `reticule.open_items`, `reticule.history`, `reticule.blame`, the mutations, `reticule.status` and `reticule.reindex`.
- Params and results are the `coderadar::api` serde types (§6). Rows carry `schema_version`. Mutations take `session_id` and `dry_run`.
- The method list and a JSON Schema per method are written into the repo as `contract/reticule-rpc-1.json`, generated from the types. Silk's toolbox and the parity tests read it.
- Reads run concurrently. Mutations and reindexes are serialized per project. A long reindex reports `progress` and can be cancelled with `rpc_cancel`.

### 10.4 Node kinds

| Kind | What it does |
|---|---|
| `reticule.project` | resident: a repo, its index status and freshness |
| `reticule.search`, `reticule.explore` | find symbols and code |
| `reticule.callers`, `reticule.affected` | call graph and blast radius |
| `reticule.smells`, `reticule.dead_code`, `reticule.clones` | quality reports, as tables |
| `reticule.cycles`, `reticule.coupling` | the reports that replace Weave's `tools/coderadar/spaghetti.py` |
| `reticule.annotations`, `reticule.history` | annotations, open items, edit history, blame |

The kinds call the same handlers as the RPC methods.

### 10.5 Acceptance

- The set loads in `weave-gpui --plugins` with no Silk, and the kinds compute against the Weave repo.
- `reticule.*` results match `coderadar::api` called in-process, in both modes, for every method.
- A slow `reticule.reindex` does not block concurrent reads on the same project.
- **Eviction under load:** with the idle time set to 0, a loop of reads and a reindex on one root, plus a sweep every 10 ms, never fails a request and never evicts a project that has work in flight. Afterwards the code database's lease is released.
- Release v0.1.0 with Windows, Linux and macOS binaries and SHA-256s.

## 11. Dependency refresh (milestone M0, started)

| Item | State |
|---|---|
| Branches `dev_okfgraph` in Weave and Silk, from `dev_rustify` | created locally; no upstream, not pushed |
| Silk: `okfgraph` 0.18.1 → 0.19.0 (`client`) | in `Cargo.toml` and `Cargo.lock` |
| Silk: `embroider` =0.16.1 → =0.17.1 | in `Cargo.toml` and `Cargo.lock` |
| Silk: `bobine` 0.10 → 0.13 | in `Cargo.toml` and `Cargo.lock` |
| `cargo check -p silk-okf -p silk-onnx-serve` | done: both compile. `convert.rs` builds bobine's `ProgressHooks` with its builder (`#[non_exhaustive]` since bobine 0.11). |
| Silk `cargo xtask pins` | done: passes, including against OKFgraph 0.19.0's manifest (`ort` 2.0.0-rc.13 on both sides). The stale "embroider 0.16" reason text is updated; the unit-test fixtures keep their sample versions, which are only parser input (10/10 pass). |
| `spaghetti.py` reads `schema_version` | done: rows stamped with an unknown version are refused as drift (exit 2); unstamped rows from older CodeRadar are accepted. Self-test covers both queries. |
| Weave CI: CodeRadar 0.17.1 in `structural-gates` | done: installs `coderadar-rs==0.17.1`, indexes, and runs `spaghetti.py --gate --baseline tools/coderadar/spaghetti_baseline.json`. |
| Baseline | done: `spaghetti_baseline.json` lists today's 9 prod god classes (`WeaveWindow`, `Document`, `InspectorPanel`, `DockHost`, `Engine`, `Server`, `Array`, `Bindings`, `WasmBackend`) and 2 file cycles (`weave-gpui`: `app_shell`/`edit_buffer`/`file`/`lib`/`title`; `weave-core`: `engine/effects` ↔ `engine/eval`). It may only shrink: a new finding fails, and so does a fixed one still listed (rewrite with `--write-baseline`). |

`spaghetti.py`'s hand-rolled cycle and hub parts can then defer to `coderadar cycles` / `coupling`. They go away entirely once Reticule's kinds exist.

## 12. Order of work

| Milestone | Repo(s) | Content | Needs |
|---|---|---|---|
| **M0** | Silk, Weave | dependency refresh (§11) | — |
| **M1** | OKFgraph | schema v12 and session ops, including ranged `blob_get` and `history_reap`; latency bar met; release 0.20.0 (§4) | — |
| **M2** | Silk, Weave | session store on OKFgraph; Macrame removed (§5). Works with today's compiled-in Silk. | M1 |
| **M3** | CodeRadar | features, library API, serde types, concurrency; release 0.18.0 (§6) | — |
| **M4** | Reticule | plugin v0.1.0: service mode, `rpc = "reticule"`, standalone `serve` mode, node kinds; no MCP (§10) | M3, M5 (service mode and RPC namespaces) |
| **M5** | Weave | plugin host: service mode, detached computes, control channel, asynchronous plugin-to-plugin RPC routing, provisioning with compatibility pairings, UI surface declarations, orphan-free children (§7, §3.5) | — |
| **M6** | Weave, Lace-gpui | `weave-agent-ui/1` contract, generic Lace widgets, `crates/weave-agent-ui` with a fake-plugin test (§9.1–§9.4 steps 1–3) | M5 |
| **M7** | Silk, Weave | `silk-weave` and `silk-weave-plugin`, the `code` toolbox over direct RPC, Silk serving `weave-agent-ui/1`, `crates/weave-silk` removed (§8, §9.4 steps 4–5) | M2, M4, M5, M6 |
| **M8** | all | releases: Silk 0.6.0, Weave 0.3.0, reticule 0.1.x, with `packaging/plugins.json` pairing them and its consistency check green in all three repos' CI (§7.5) | M7 |

Dropped from the first version of this plan: the stage-1 `silk-weave-ui` pack, the stage-2 `weave-ui 1` declarative protocol, and the old M8/M9.

**What can run in parallel:**
- M1 → M2 (session data);
- M3 (CodeRadar library);
- M5 → M6 (plugin host, then native UI).

M4 joins the CodeRadar and plugin-host tracks once M3 and M5's service and RPC frames are done; it need not wait for the rest of M5. Everything meets at M7.

**Process rules** (carried over from the review series):
- each milestone lands on its repo's dev branch with targeted tests only;
- releases are tagged on `main` after a fast-forward, and only on green CI;
- Weave's CI must be unblocked first: every run since v0.2.6 was refused for billing (report 21 N26, report 22).

## 13. Risks

| Risk | Mitigation |
|---|---|
| **Saving each chat message is now an HTTP call to `okf serve`, not an in-process write.** | It's loopback with a batch append and one transaction per turn. M1 has a pass bar (p95 < 5 ms) and a stop line (p95 > 20 ms) before Silk depends on it (§4.4). |
| **A hard crash leaves runs "running", claims held, or a lock behind.** | OS file locks, 60 s leases and checked discovery free the database. `history_reap` marks the runs `interrupted` and releases their claims. Children die with their host (§3.5). |
| **Idle eviction in `reticule` drops a project with work in flight.** | Counted handles plus the write lock gate eviction, and eviction releases the code-database lease explicitly (§10.2). |
| **Large tool output floods the UI RPC.** | Pages are bounded, large content arrives as preview plus hash, and the rest is fetched in chunks (§9.3). |
| **A version mismatch between Weave, Silk and `reticule` goes unnoticed.** | Pairings in `plugins.json`, checked by `plugins.ensure`, at load and in CI (§7.5). |
| **Ladybug's full-text search and `BLOB` performance for transcripts are unknown.** | Measure in M1. The blob fallback to content-addressed files is internal to OKFgraph. |
| **Plugin-to-plugin RPC (`silk` → host → `reticule`) deadlocks or stalls the host's pipe reader.** | The reader only parses and hands off; every forwarded call is its own task with a timeout and `rpc_cancel` (§7.4). The concurrent slow-query test is part of M5 (§7.7) and is repeated with the real plugins in M7 (§8.4). |
| **A new Silk UI control needs a Weave change.** | Accepted (D7). Keep `weave-agent-ui/1` small and generic; an older Weave shows the fallback and names the missing surface (§7.6). |
| **Native surfaces lose polish compared with `silk-gpui`'s custom views.** | Port view by view and compare by hand against the compiled-in UI before `weave-silk` is deleted (§9.4 step 5). Add generic widgets to Lace instead of special cases. |
| **Standalone and Weave-hosted Silk diverge in how they call CodeRadar.** | One `reticule.*` schema, generated from `coderadar::api` types, and one handler table in `reticule` for both modes (§10.2, §10.3). Parity tests run over both transports. |
| **More processes per window** (§3.4) | Leases and `--idle-exit`. One CodeRadar process instead of two. A multi-database owner is a later option. |
| **Five contracts to version** (weave-node, weave-control, `weave-agent-ui`, `okf-ops`, `reticule-rpc`) | Every contract keeps the existing rules: a minor only adds, and a major is refused at handshake. Each plugin names the revisions it was built against, and `plugins.json` records the pairings (§7.5). |
| **Canvas-editing tools get slower over the control channel** | They are one JSON-RPC each, and batch where an agent makes many edits. Measure in M7 against the in-process path. |

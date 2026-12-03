# OKFgraph in Weave and Silk — Integration Requirements

*Companion to [`SILK_RUST_PLAN.md`](SILK_RUST_PLAN.md) §12 and R4, and to
[`RUST_MASTER_PLAN.md`](RUST_MASTER_PLAN.md) §5.4. Written 2026-11-29 against OKFgraph
`0.16.1` (`dev_0.16.1` @ `38f8253`), embroider `0.15.1`, and Python Silk `dev` @ `2cfce43`.*

This document lists what Weave and Silk need **from OKFgraph** (and, for one item, from
embroider), why, and how we will know each item is done. It is written so it can be copied
into the OKFgraph repository as a work list. Every item has an id (`OKF-n`), a priority, and
an acceptance check.

- **P0**: blocks Silk milestone M-S8 (OKF in Rust Silk, Phase 4).
- **P1**: needed before Silk v0.2.0 ships in Weave (Phase 5).
- **P2**: makes the integration better; can follow later.

---

## 1. How Weave uses OKFgraph

```text
weave-gpui.exe ──(links)── silk-okf ──(links, client only)── okfgraph [features = "client"]
     │                         │
     │                         └── HTTP /ops, /jobs, /health ──► okf serve  (one per .okfgraph/okfgraph.db)
     │                                                              ├─ LadybugDB (lbug), exclusive lock
     │                                                              ├─ embroider + ORT   (lane A)
     │                                                              ├─ bobine (pdf)       (lane A)
     │                                                              └─ external embedder  (lanes B / C)
     │                                                                    ├─ silk-onnx-serve  (lane B)
     │                                                                    └─ llama-server     (lane C)
     ├── okf CLI, okf-mcp in an IDE ──────────────────────────────► the same okf serve
```

- **Inside `weave-gpui.exe`** we want only the light part of OKFgraph: settings and their
  validation, model and space-pin metadata, the op request/response types, and an HTTP
  client.
- **Everything heavy stays in `okf serve`**, a separate process: LadybugDB, ONNX Runtime,
  bobine, and the SQLite producer. That is a standing rule for Weave (master plan §8 rule 3:
  heavy C++ runtimes live in sidecars). It also follows from LadybugDB's exclusive file
  lock: only one process may open a graph database, so the CLI, `okf-mcp`, and every Weave
  window must share one daemon per database.
- Silk talks to the daemon through the `/ops/*` and `/jobs/*` HTTP API, **not** through MCP.
  MCP stays the interface for external IDEs (`okf-mcp`, or `/mcp` on `okf serve`).

---

## 2. What OKFgraph 0.16.1 looks like today

### 2.1 Dependencies that matter

| Dependency | Optional? | Used by | Problem for Weave |
|---|---|---|---|
| `lbug =0.22.1` (LadybugDB, C++) | **no** | `store`, `ops`, `ingest`, `export`, `purge`, `detach`, `converters`, `image_ingest` | links a C++ database into the GUI even if Weave never opens a graph itself |
| `rusqlite 0.41` (`bundled`) → `libsqlite3-sys 0.39.1` | **no** | only `producers.rs` (the SQLite *source* producer: `okf produce --from sqlite`, `Router::produce`, `Router::sync`) | a **second statically linked SQLite** next to macrame's libsql inside `weave-gpui.exe` (symbol clash or two SQLite runtimes) |
| `embroider =0.15.1` + `ort =2.0.0-rc.13` | yes (`embed`, **on by default**) | `embed`, `ingest`, `image_ingest`, `converters` | ORT must never load in `weave-gpui.exe` |
| `bobine =0.10.0` | yes (`pdf`) | `pdf.rs` | heavy; daemon only |
| `reqwest 0.12` (`blocking`) | yes (`external`) | `embed/external.rs`, `server/client.rs` | the **blocking** client panics if called inside a tokio runtime, which is where Silk runs |
| `mordant`, `toml`, `serde`, `time`, `sha2`, `uuid`, `url`, `glob`, `fd-lock`, `base64` | no | settings, markdown, utilities | fine |
| `rmcp =3.11.0` | yes (`mcp`) | `mcp`, `okf-mcp` | Silk uses the same exact pin |

The rusqlite finding comes from the dependency trace in the request that started this
document: `cargo tree -i rusqlite` shows it as a direct dependency of `okfgraph` only, and
`producers.rs` is its only user in production code (`read_schema`, `observe`, `run`).

### 2.2 What is already there and useful

- `server::client::{discover, discovery_file, OpHttpClient}`: discovery checks `/health`
  for the *same* database before it trusts a record, which also covers a reused pid.
- Server routes: `GET /health` (`db_path`, `created`, `pid`, `ops`, `lanes`), `GET /ops`,
  `POST /ops/{op}`, `GET|POST /jobs`, `POST|GET /jobs/{id}`, `POST /jobs/{id}/cancel`,
  and `/mcp` with the `mcp` feature.
- `ops::Router::call(op, params)` with about 30 named ops.
- `settings` (55 settings in `table.rs`, with env-var and flag names, defaults and
  `checks()`), `DIM_LADDER`, `DEVICES`, `PRECISIONS`, `DEFAULT_MODEL_ID`,
  `DEFAULT_RERANK_MODEL_ID`, `GRAPH_HOME`, `DEFAULT_DB_PATH`.
- External embedding lane: `backend`, `endpoint_url`, `api_key_env`, `embed_identity`
  (`auto` reads the server's identity), `embed_counter` (`server-tokenize`, `gguf-meta`,
  `declared`, `heuristic`), and the same for rerank and image models.
- Space pins: `check_pins`, `check_engine_pins`, and a 7-field space string (`space_fields`).

### 2.3 What Python Silk duplicates today, and should not have to

`functions/okf_graph.py` and `okf_wiring.py` copy OKFgraph knowledge into Silk:
`KNOWN_MODELS`, `KNOWN_RERANK_MODELS`, `MODEL_PRECISIONS`, `VISION_MODELS`,
`VISION_MAX_DIM`, `MODEL_LADDERS`, `RERANK_MODEL_MAX_TOKENS`, `RERANK_MAX_TOKENS`,
`RERANK_COUNTS`, `POOLINGS`, `FAMILY_PREFIXES`, `FAMILY_LADDERS`, `DIM_RANGE`,
`LADDER_DIMS`, `DEVICES`, the precision lists, `GRAPH_DIR`, `DEFAULT_DB_NAME`, plus
`embed_prefixes.py` and `knowledge_kinds.py`, and timeouts for start, stop, calls and
re-embedding. It also launches `okf` with `subprocess.Popen` and its own flags.

In Rust, all of that should come from OKFgraph (and embroider), so there is one source of
truth. That is the point of most items below.

---

## 3. Requirements

### OKF-1 (P0) — A client-only build: split the features

Build `okfgraph` with **no LadybugDB, no SQLite, no ORT, no bobine** and still get
settings, metadata, op types and the client.

Proposed features (names are a suggestion):

```toml
[features]
default = ["store", "embed", "external", "vision", "producer-sqlite"]   # same as today for CLI users
meta            = []                                   # settings, model/space metadata, op types, errors
client          = ["meta", "dep:reqwest"]              # async HTTP client + discovery (OKF-4)
client-blocking = ["client", "reqwest/blocking"]       # today's OpHttpClient, for the CLI and Python bindings
store           = ["meta", "dep:lbug"]                 # the graph database and everything that opens it
producer-sqlite = ["store", "dep:rusqlite"]            # okf produce --from sqlite, Router::sync("sqlite")
embed           = ["store", "dep:embroider", "dep:ort"]
external        = ["store", "dep:reqwest"]
vision          = ["embed", "dep:image"]
pdf             = ["store", "dep:bobine"]
server          = ["store", "dep:axum", "dep:tokio"]
cli             = ["store", "dep:clap", "dep:tokio"]
mcp             = ["server", "cli", "external", "dep:rmcp"]
```

Where today's modules would land:

| Feature | Modules |
|---|---|
| `meta` | `error`, `settings`, `model`, `markdown` (mordant), `search` (ranking helpers), `roots`, `util`, `pycompat`, the op request/response types (new, OKF-3), space-pin parsing (from `embed/mod.rs`: `space_fields`, `check_pins` without an engine) |
| `client` | `server/client.rs` (made async, OKF-4), discovery |
| `store` | `store`, `ops` (the `Router`), `ingest`, `export`, `purge`, `detach`, `converters`, `image_ingest`, `diagnostics` |
| `producer-sqlite` | `producers` (the only `rusqlite` user) |
| `embed` / `external` / `vision` | `embed/mod.rs` engines, `embed/external.rs` |

Two code moves make this work:

1. **Space-pin logic** that only parses and compares strings moves out of `embed/mod.rs`
   into `meta` (`okfgraph::meta::space`). `check_engine_pins`, which needs a live engine,
   stays under `embed`/`external`.
2. **`producers.rs`** becomes a feature-gated module. `Router::produce` and `Router::sync`
   answer `feature_disabled { feature: "producer-sqlite", fix: "build okf with --features
   producer-sqlite" }` when it is off, instead of failing to compile.

Default features stay as they are, so `cargo install okfgraph` and today's CLI users see no
change.

**Acceptance.**
- `cargo tree -p okfgraph --no-default-features --features client -e normal` contains none
  of `lbug`, `rusqlite`, `libsqlite3-sys`, `ort`, `embroider`, `bobine`, `image`, `axum`.
- `cargo build --no-default-features --features client` passes in CI on Windows MSVC, Linux
  and macOS.
- The default build's tests are unchanged.
- `bindings/python` still builds and passes its tests.

**Status (2026-11-29): done** on okfgraph `dev_0.17.0`. As built, `embed` and `external`
stay independent of `store` (they compile on their own). `cli` and `server` imply `store`
plus `client-blocking`. The new code is `FEATURE_DISABLED`, with `fields.feature` and a
`remedy`. `scripts/check_client_tree.py` runs the `cargo tree` check in CI for `client`
and for meta only. The space-pin move (item 1) waits for OKF-2.

### OKF-2 (P0) — Model metadata without ONNX Runtime (needs embroider)

Silk's nodes must list models, precisions, dimension ladders, vision partners and rerank
limits **before any daemon runs**, offline, from the GUI process. In Rust that data lives in
`embroider::acquire` (`builtin_models`, `lookup_model`, `ModelSpec`, `TaskSpec`, the
`*_MODEL` constants). But `embroider` 0.15.1 makes `ort`, `tokenizers`, `hf-hub` and
`ndarray` required, so reading the registry links ONNX Runtime.

**Requirement on embroider (0.16):** a `registry` feature with the model and task registry
and no ORT, tokenizers, hf-hub or ndarray. The inference parts move behind a default
`runtime` feature. *(Decided 2026-11-29: a feature, not a separate `embroider-registry`
crate.)* `okfgraph`'s `meta` feature depends on
`embroider = { default-features = false, features = ["registry"] }`.

**Requirement on OKFgraph:** `okfgraph::meta::models` re-exports what Silk needs, so Silk
does not depend on embroider directly:

```rust
pub struct EmbedModelInfo { pub id: &'static str, pub family: &'static str, pub native_dim: u32,
    pub ladder: &'static [u32], pub precisions: &'static [&'static str], pub max_tokens: u32,
    pub pooling: Pooling, pub prefixes: Option<Prefixes>, pub vision_partner: Option<&'static str> }
pub struct RerankModelInfo { pub id: &'static str, pub max_tokens: u32, pub precisions: &'static [&'static str], pub counts: &'static [&'static str] }
pub fn embed_models() -> &'static [EmbedModelInfo];
pub fn rerank_models() -> &'static [RerankModelInfo];
pub fn vision_models() -> &'static [VisionModelInfo];
pub fn family_ladder(family: &str) -> Option<&'static [u32]>;
pub const DIM_RANGE: (u32, u32) = (32, 1024);
```

This replaces every table listed in §2.3.

**Acceptance.** `okfgraph --no-default-features --features meta` exposes those functions,
and a test compares them with `embroider`'s full registry (run in the default build), so the
two cannot drift.

**Status (2026-11-29): done.** embroider 0.16.0 (tagged on `main`, published to crates.io
and PyPI) has `registry` and a default `runtime` feature. okfgraph `dev_0.17.0` depends on
`embroider =0.16.0` from crates.io. As built, compared with the sketch above:
- `meta::models`: `embed_models()`, `vision_models()`, `rerank_models()` (each returns a
  `Vec`, builtins only), `embed_model(id)`, `external_families()` / `external_family(id)`,
  `family_ladder(id)` and `DIM_RANGE = (32, 1024)`. Widths are `usize`, as in embroider.
- `precisions` lists the measured tiers (`fp32` always, then `fp16`, `int8`, `q8`); `auto`
  is a request, not a tier. A test checks that each listed tier is the one embroider loads.
- Builtin models carry no family, pooling or prefixes in embroider, so those fields exist
  only on `ExternalFamily` (today `nomic-v1.5`, now the one table the external lane reads).
  Per-lane precision and counter choices stay in the settings schema's `enum`s (OKF-8).
- `client` now links embroider (registry only). `check_client_tree.py` bans `ort`,
  `tokenizers`, `hf-hub` and `ndarray` instead of embroider.

### OKF-3 (P0) — A typed, versioned op contract

Today ops take and return `serde_json::Map`. Silk needs to call them safely and to know when
the daemon it found speaks a different version.

- **Typed params and results** for each op in `okfgraph::meta::ops` (`Serialize +
  Deserialize`), shared by the server and the client. Example: `SearchParams { query,
  top_k, filters, rerank, include_body }` → `SearchResult { hits: Vec<Hit> }`.
- **One envelope**, documented: `{ ok: bool, op, data?, error?: { kind, message, fix?,
  details? } }`. `kind` is a stable, closed set: `not_found`, `invalid_params`,
  `space_mismatch`, `locked`, `busy` (a write or a re-embed is in progress),
  `feature_disabled`, `cancelled`, `io`, `internal`. **`fix`** is a sentence a person
  can act on (this is Silk's "errors carry the fix" rule; the model sees it too).
- **A contract version** in `/health`: `contract: "okf-ops/1"`, plus `version` (the crate
  version) and `features` (which of `embed`, `pdf`, `producer-sqlite`, `vision` the daemon
  was built with). Compatibility rule: a client accepts a daemon with the same contract
  major. New ops and new optional fields are minor changes.
- **The op list** from `GET /ops` gains each op's kind (`read` / `write`) and whether it is a
  job (OKF-5), so Silk can assign a tool floor (read-only vs. mutating) without a table of
  its own.

**Acceptance.** A contract test in OKFgraph serializes every op's params and results to JSON
fixtures in `tests/contract/okf-ops-1/`. Silk runs the same fixtures against its client.
Changing a fixture without bumping the contract fails CI.

**Status (2026-11-29): done** on okfgraph `dev_0.17.0`, with these decisions:
- **Params** are typed for all 32 served ops (`okfgraph::meta::contract`, the trait `Op`).
  **Outputs** are typed where the shape is fixed: `SearchHit`, `Concept`, `EmbedResult`,
  `UpdateResult`, `DeleteResult` and others. `read`, `ingest`, `doctor`, `diff`, `lanes`,
  `pin_info` and a few more stay `Value`, because their shape depends on the params. Every
  type has a flattened `rest` map, so a field the contract does not type is kept, not
  dropped. `search` returns a list of hits, as it does today, not `{hits}`.
- **Envelope.** The wire stays Python 0.15's `{code, message, fields, remedy}`, because the
  parity matrix compares envelopes key by key. `remedy` is the *fix* and `fields` the
  *details*. The *kind* is `ErrorCategory`, a closed function of the code, read with
  `OkfError::category()`. The plan's set grew by `unavailable` (no ORT, lane down,
  `CONTRACT_MISMATCH`), `refused` (detached, purge guard) and `outcome` (doctor/lint/diff
  findings).
- **`/health`** has `contract: "okf-ops/1"`, `version`, `features` and `op_catalog` (kind
  and job flag per op). `GET /ops` stays a list of names, for 0.15 clients.
- **`OkfClient::connect`** returns `CONTRACT_MISMATCH` for an owner with another major or
  with no contract (0.16), instead of `None`, because that owner still holds the lock.
- **Fixtures** are real calls recorded from the parity runner, up to four per op,
  `<root>`-relative and with embeddings shortened. `scripts/check_contract_fixtures.py`
  fails a PR that changes or deletes a fixture of the current major. Silk copies
  `tests/contract/okf-ops-1/` and runs the same round-trip.
- The server still parses its params from the JSON map, not from the typed structs. The
  round-trip of the recorded calls is what keeps the two in step.

### OKF-4 (P0) — An async client

`OpHttpClient` uses `reqwest::blocking`. Calling it inside a tokio runtime (where all of Silk
runs) panics, and wrapping every call in `spawn_blocking` hides real errors.

```rust
pub struct OkfClient { /* reqwest::Client, base url, token (OKF-7) */ }
impl OkfClient {
    pub async fn connect(db_path: &Path, timeout: Duration) -> Result<Option<Self>>;   // discover + health + contract check
    pub fn at(url: Url, token: Option<String>) -> Self;
    pub async fn health(&self) -> Result<Health>;
    pub async fn call<P: Op>(&self, params: &P) -> Result<P::Output>;                  // typed (OKF-3)
    pub async fn call_raw(&self, op: &str, params: Value) -> Result<Value>;
    pub async fn submit_job<P: Op>(&self, params: &P) -> Result<JobId>;
    pub async fn job(&self, id: &JobId) -> Result<JobStatus>;
    pub fn job_events(&self, id: &JobId) -> impl Stream<Item = Result<JobEvent>>;      // OKF-5
    pub async fn cancel_job(&self, id: &JobId) -> Result<()>;
}
```

The blocking client stays under `client-blocking` for the CLI and the Python bindings
(`bindings/python`), which OKFgraph keeps as thin wrappers.
Discovery itself (`discover`) is also offered as `async`.

**Acceptance.** A tokio test calls every op type through `OkfClient` against a test server,
with no `spawn_blocking`.

**Status (2026-11-29): done** on okfgraph `dev_0.17.0` (except `job_events`, which is OKF-5).
As built: `at(url)` takes a string and has no token yet (OKF-7). `submit_job` takes only a
`JobOp` (today `reembed`) and returns a `JobTicket {job, status, op}`. `cancel_job` returns
the `JobStatus` the server reports, usually `cancelling`. `jobs()` lists them all. A job's
typed result is `JobStatus::output::<P>()` and its typed error is `failure()`. There is no
`wait_job`: the `client` feature has no tokio, so callers poll `job()` with their own
runtime's sleep. A tokio test against a live server covers the typed ops and a reembed job.

### OKF-5 (P1) — Long operations as jobs, with live progress and cancel

`import_files`, `reembed`, `reindex`, `sync`, `produce`, `import_bundle` and
`export_bundle` can take minutes to hours. The jobs API exists; Silk needs it complete:

- every long op can be submitted as a job (`POST /jobs` with `{op, params}`);
- `JobStatus { id, op, state: queued|running|done|failed|cancelled, progress: { fraction,
  done, total, message }, started_at, result?, error? }`;
- **live progress**: `GET /jobs/{id}/events` as Server-Sent Events (progress lines, then a
  final `done` / `failed` / `cancelled`). Silk's Knowledge Graph node shows it as a progress
  bar without polling;
- **cancel** is documented: what is kept (finished batches committed, the rest not), and the
  graph is left consistent (no half-written concept). `reembed` already has
  `try_claim_reembed` and a cancel path, which is the model to follow;
- a running write job makes other write ops answer `busy` (with the job id) instead of
  waiting silently on the lock.

**Acceptance.** A test starts a large import, reads at least three progress events, cancels,
and checks `lint` reports a consistent graph.

**Status (2026-11-30): done, released in okfgraph 0.18.0.** As built:
- `JOB_OPS` is all seven ops; `POST /jobs/{op}` as before (no `{op, params}` body change).
  One job at a time. A second job, or a write over `POST /ops/{op}`, answers 409
  `JOB_IN_PROGRESS` with `fields.job` (`REEMBED_IN_PROGRESS` while a reembed runs, as in
  0.17). Reads keep working. The busy check covers `/ops` only; `/mcp` tools still wait on the
  owner lock.
- The view keeps 0.17's flat fields (`status`, `phase`, `done`, `total`) and adds `progress
  {fraction, done, total, message}` and `cancellable`. The status field is `status`, not
  `state`.
- `GET /jobs/{id}/events` polls every 100 ms and sends `progress` on each change, then the
  final event. `OkfClient::job_events` returns `JobEvents` with an async `next()`, not a
  `Stream` (no stream runtime in the client).
- Cancel: `reembed` and `import_files` stop at the next batch. `import_files` runs 16 files
  per batch, each committed; a cancel rebuilds the indexes and reports `imported {files,
  total}` and `resumable: true`; rerunning the import finishes it. The other job ops can be
  cancelled only while queued.
- Tests: a lib test cancels a 64-file import after two batches (progress 0/16/32), checks
  doctor counts 32 concepts, then reruns to 64; another streams a 64-file import job over
  HTTP to `done`, with writes busy meanwhile. The acceptance's "three progress events, then
  cancel" is split across the two (with a fast stub embedder the HTTP stream may coalesce
  steps), and doctor's concept count stands in for `lint`.

### OKF-6 (P0 for the basics, P1 for leases) — Daemon lifecycle you can rely on

Silk's `OkfDaemonManager` finds or starts one daemon per database, and must never kill a
daemon someone else is using.

**P0 basics:**
- `okf serve --db <path> --port 0` picks a free port and writes the real url to the
  discovery file.
- The discovery file is written **atomically** (write to a temp name, then rename) and
  **only after** the database is open and the lock is held, so "file exists" means "ready".
  It is removed on clean exit.
- Its format is documented and versioned: `{ format: 1, url, pid, db_path (canonical),
  started_at, version, contract, token_file? }`.
- If another process holds the LadybugDB lock, `okf serve` exits with a stable exit code and
  one JSON line on stderr: `{ kind: "locked", holder_pid?, fix }`. The manager can then
  discover the holder instead of retrying.
- A flag for spawned children that must not open a console window on Windows is not needed
  in OKFgraph (the parent passes `CREATE_NO_WINDOW`), but `okf serve` must not need a TTY.
- Graceful shutdown on `POST /admin/shutdown` (token-protected, OKF-7) as well as on
  Ctrl+C / SIGTERM, finishing or cancelling running jobs first.

**Status of the basics (2026-11-29): done** on okfgraph `dev_0.17.0`, except
`POST /admin/shutdown`, which waits for OKF-7's token. As built:
- `--port N` means `127.0.0.1:N` (and conflicts with `--listen`). `--listen 127.0.0.1:0` works too.
- The record has `started_at` in Unix seconds. `db_path` is canonical and has no Windows `\\?\`
  prefix. `token_file` comes with OKF-7.
- Exit code **3** means locked. The stderr line is `{kind: "locked", code, db_path, holder_pid,
  holder_url, fix}`, with the `holder_*` fields taken from the holder's record.
- lbug's "Could not set lock" is now `DB_LOCKED`, not `INTERNAL`.
- On Windows, shutdown also listens for Ctrl+Break, console close and system shutdown.
  Running jobs are cancelled and given up to 60 s to stop.
- A two-process test (`tests/serve_lifecycle.rs`) covers `--port 0`, the locked refusal, and a
  killed owner's stale record being replaced.

**P1 leases** (so a shared daemon stops when nobody needs it, and never while someone does;
*decided 2026-11-29: leases, not idle exit alone*). The CLI and `okf-mcp` take a lease too
while they are connected:
- `POST /leases { client: "weave-gpui", pid }` → `{ lease_id, ttl }`; `POST
  /leases/{id}/renew`; `DELETE /leases/{id}`.
- `okf serve --idle-exit <seconds>`: exit when there is no lease, no running job, and no
  request for that long. Off by default (CLI users keep today's behaviour). Silk starts its
  daemons with it, so a daemon Silk started goes away after Weave closes, while a daemon a
  person started by hand, or one an IDE's `okf-mcp` holds a lease on, keeps running.
- `/health` reports `leases` (count) and `jobs` (running count).

**Acceptance.** Start a daemon from Silk, attach the `okf` CLI and an `okf-mcp` client,
close Weave: the daemon stays. Close the others: it exits after the idle time.

**Status of leases (2026-11-30): done, released in okfgraph 0.18.0, Silk side not
checked.** `ttl` is 60 s. `okf` (while it borrows an owner) and `okf-mcp --connect` (for the
whole session) hold a lease; the blocking client's `OpHttpClient::lease` renews every ttl/3
and releases on drop. `--idle-exit` ignores `GET /health`, so a manager polling it does not
keep an owner alive. `POST /admin/shutdown` (token-protected) is in, too. `/health` also
reports `idle_exit` and `auth`. Lib tests: a lease keeps an `--idle-exit` owner up and its
release lets it exit; admin shutdown refuses no token and stops the owner. The three-client
acceptance runs once Silk's manager exists.

### OKF-7 (P1) — Local access control

`okf serve` exposes destructive ops (`delete`, `purge_deleted`, `import_files` with a path)
on a TCP port. Any local process, including a web page in a browser that can reach
`127.0.0.1`, could call them.

- Bind `127.0.0.1` by default (and refuse a non-loopback bind without an explicit
  `--allow-remote`).
- **A bearer token, on by default** *(decided 2026-11-29)*, generated at start, written to a
  token file next to the discovery file with user-only permissions (ACL on Windows), and
  required on every route except `GET /health`. The discovery file names the token file; it
  does not contain the token. `okf serve --no-auth` turns it off for local scripting; the
  daemon then says so in `/health` (`auth: false`) and on stderr at start. Scripts that call
  the HTTP API today read the token file (documented in the release notes as a breaking
  change for 0.18).
- Reject requests whose `Host` header is not loopback (DNS-rebinding guard), and send no
  CORS headers.

**Acceptance.** A request without the token gets 401. A request with a foreign `Host` gets
421. The CLI, `okf-mcp`, and Silk all find the token through the discovery file.

**Status (2026-11-30): done, released in okfgraph 0.18.0 (the breaking change), Silk side not
checked.** The token is 64 hex characters in `<db>.serve.token`: mode 0600 on Unix; on Windows
`icacls /inheritance:r /grant:r <user>:F` runs before the token is written. The record gains
`auth` and `token_file`. 401 is `AUTH_REQUIRED` with `WWW-Authenticate: Bearer`; 421 is
`HOST_REFUSED`; `--allow-remote` drops both the bind refusal and the `Host` check. `/mcp`
needs the token too. Clients: `OkfClient::connect` and `blocking::connect` read the token
through the record (Silk gets it for free by connecting this way), `with_token` otherwise,
`OKFGRAPH_TOKEN` as the fallback; Python `OKFClient(..., token=)`, `token_for`, `connect`.
Lib tests cover 401, 421 and the open `/health`; the parity smokes (`check_client`,
`check_jobs`, `check_mcp_connect`, `check_mcp_http`) pass with the token.

### OKF-8 (P0) — Lane B and C: a stable external-embedder contract

Silk wires OKFgraph to an embedder it already runs, so a model is loaded once:
`silk-onnx-serve` (lane B, embroider over HTTP) or `llama-server` (lane C, GGUF).

- **Settings by file, not by 55 flags:** `okf serve --settings <file.json>` (or `-` for
  stdin), with the same names as `settings/table.rs`. An unknown key is an error.
- **Settings schema:** `okf settings --schema` (and `okfgraph::meta::settings::schema()`)
  as JSON Schema, with each setting's type, default, allowed values, env and flag name, and
  `show_when`-style dependencies (for example `endpoint_url` only when `backend =
  external`). Silk builds the Knowledge Graph node's form from it, so new settings appear
  without a Silk release.
- **Lane B parity:** with `backend = external`, `embed_identity = auto`, and
  `endpoint_url` pointing at `silk-onnx-serve`, the vectors equal in-process embroider's
  (`abs = 0`), and the space pin is identical. This holds only if both sides link the
  *same* embroider version, so the two pin `embroider` in lockstep (OKF-11).
- **Lane C pins:** the GGUF space pin format `gguf/<stem>+p<6hex>` is documented, with
  how `<6hex>` is computed (which header fields go into the hash), and is kept stable across
  releases. `embed_counter = server-tokenize` uses `POST /tokenize` on llama-server.
- **What `/health` reports per lane:** `lanes: { embed: { backend, model_id, space_pin,
  dim, counter }, rerank: {...}, image: {...} }`. It must show the pin the database holds
  and the pin the engine would produce, so a mismatch is visible before any op fails.
- **A mismatch is refused, loudly:** `space_mismatch { db_pin, engine_pin, fix: "re-embed
  with … or switch back to …" }`. A re-embed is the only way to change the space (OKF-5
  job).
- **The external API OKFgraph expects** is written down: the routes (`/v1/embeddings`,
  `/v1/images/embeddings`, `/v1/rerank`, `/tokenize`, `/v1/models`), the request and
  response shapes, and how `embed_identity = auto` reads `/v1/models`. Silk builds
  `silk-onnx-serve` to that document.

**Acceptance.** An integration test runs lane A, lane B (against a `silk-onnx-serve` build)
and lane C (against llama-server with a small GGUF) on copies of one bundle and checks the
pins and, for A vs. B, `abs = 0`.

**Status (2026-11-30): done.** Everything but the lane C pin shipped in okfgraph 0.17.0. The
pin shipped in okfgraph 0.18.0. The A/B/C parity test is okfgraph's `tests/lane_parity.rs` (ignored by default; it takes the
host URLs from `OKF_LANE_B_URL` / `OKF_LANE_C_*`). It passes:
- Lane B ran against `python -m embroider.serve` (embroider 0.16.0, the version okfgraph links),
  which speaks the same identity contract `silk-onnx-serve` must. A and B pin one space and
  store identical vectors (42 rows, max |A − B| = 0; CPU, fp32, 512 dims).
- Lane C ran on llama-server b10715 with a jina-embeddings-v5-text-nano GGUF converted locally;
  that build cannot convert EmbeddingGemma 2 (b11361+ can). It pins
  `gguf/jina-v5-text-nano-f16+p2514fb:768`, and a graph pinned the 0.17.0 way
  (`declared/jina-v5-text-nano@…:768`) is accepted and upgraded on its next write.
- An embroider graph refuses the GGUF host (`SPACE_PIN_MISMATCH`, `differs: "host"`); the
  GGUF graph is refused by an embroider host (width guard at 512 vs 768).
- **Re-run on 2026-12-01 against Silk's Rust `silk-onnx-serve`** (release build, Silk
  `035a52b`; okfgraph 0.18.1; embroider 0.16.1, ort 2.0.0-rc.13, ONNX Runtime 1.31.1;
  `--model google/embeddinggemma-2 --device cpu --precision fp32 --dim 512`): it passes. A and B
  pin one space
  (`embroider/google/embeddinggemma-2@daa72c5…:fp32:512:8192:text_embed:v1`) and store
  identical vectors (42 rows, max |A − B| = 0), and a lane-A graph searches through the lane-B
  host. With lane B pointed at a closed port, the import is refused (`CONFIG_INVALID`), so
  nothing falls back to in-process silently. The pin carries `max_length`, so a lane-B host
  must keep the same flags to stay comparable.

The lane C pin is `gguf/<stem>+p<6hex>:<dim>` (the plan's format plus the width, as the other
spaces carry it). It is built from what llama-server reports at `GET /v1/models`
(`data[].meta`), not from the file, so it also works for a remote host. `<stem>` is the file
name or alias; `<6hex>` is SHA-256 over `n_vocab`, `n_ctx_train`, `n_embd`, `n_params`,
`size` and `ftype` (okfgraph `docs/external-api.md` gives the exact text hashed). Another
quantization or model under the same name is refused. The pin cannot see llama-server's
`--pooling`, and a fine-tune with the same shape and file size under the same name would
collide. As built:
- `/health` keeps `lanes` as it is (a parity op that must match Python 0.15) and adds `pins`:
  per lane (`embed`, `image`) `{db_pin, engine_pin, engine_loaded, match}`, plus `empty`.
  `engine_pin` is `null` until an engine loads; reading `/health` never loads one. Typed as
  `contract::PinReport` / `LanePin`.
- Pin refusals (`SPACE_PIN_MISMATCH`, `PRECISION_PIN_MISMATCH`, `MODEL_PIN_MISMATCH`,
  `DIM_MISMATCH`) are category `space_mismatch` and carry `fields.{lane, db_pin, engine_pin}`
  (plus `differs` for a space). The remedy says "switch back to … or re-embed into … with okf
  reembed"; a new `embedding_dim` needs a new graph, since reembed cannot change the width.
- `docs/external-api.md` in okfgraph is the external API document (routes, shapes, auth,
  `/v1/models` identity, `/tokenize`, the TEI rerank fallback).
- `--settings FILE|-` is a global flag, so it works for every verb and for `okf-mcp`, not only
  `serve`. Precedence is `okfgraph.toml` < env < file < flags. An unknown key is
  `CONFIG_INVALID` with `fields.setting`, and `$schema` is allowed.
- `okf settings --schema` (a Rust-only verb) and `okfgraph::meta::settings::schema()` give JSON
  Schema 2020-12 with `$id` `urn:okfgraph:settings:1`. Each property has
  `x-okf: {section, env, flag, mcp, show_when?}`, and `show_when` is `{setting: [values]}`
  (all of them must hold). The rules cover the external embed, image and rerank lanes.
- `okf settings` alone prints the merged settings.

**Follow-up (open, P2, found 2026-12-03).** `ExternalReranker::open` (`src/embed/external.rs`
~1188) builds its base with `.trim_end_matches("/v1")`, which strips **repeatedly**. So an
endpoint whose last path segment before `/v1` is itself `v1` loses both segments.
`silk-onnx-serve` once named its first handle `v1` (`…/views/v1/v1` became `…/views`, and
rerank and tokenize returned 404). Silk now names handles `view-{n}`, so Silk needs no okfgraph
change. The okfgraph fix is one line: `strip_suffix("/v1")`, as `ExternalEmbedder::tokenize_url`
already does, plus a test with a `…/v1/v1` endpoint. Silk keeps `view-` in any case, for
okfgraph releases before that fix.

### OKF-9 (P1) — The SQLite producer stays, behind its feature

The SQLite producer is a real feature (`okf produce --from sqlite`, delta-aware `sync` with
a content-hash cursor). It must keep working in the CLI and the daemon. It only has to be
**out of the client build** (OKF-1).

- `producer-sqlite` is in the default features.
- `okf serve` built with it answers `produce` and `sync` for `sqlite` as today. A daemon
  built without it lists `producer-sqlite` as missing in `/health.features`, and the op
  answers `feature_disabled` with the fix.
- Silk exposes produce/sync to the model only if the daemon reports the feature.
- RUSTSEC tracking (`0374fb67` cleared RUSTSEC-2026-0459) stays in `deny.toml`.

**Acceptance.** `okf produce --from sqlite` passes its tests in the default build. A client
build has no `rusqlite` (OKF-1).

**Status (2026-11-30): done, released in okfgraph 0.18.0, Silk side not checked.**
`producer-sqlite` is a default feature; `cargo deny` runs in CI with `ignore = []`; a
build without the feature answers `FEATURE_DISABLED` (unit test). `/health.features` shows
the feature by its absence, not as a "missing" entry. Checking this found that
`okf produce --sync` had always failed with `MISSING_PARAM` (the `--from` value never
reached `producer`). That is fixed, and a lib test now covers produce, an unchanged-cursor
sync and a changed source in CI's `store,producer-sqlite` build. The client tree check
still finds no `rusqlite`.

### OKF-10 (P1) — Release binaries Weave can ship

Weave's installer (master plan Phase 6, M8) bundles `okf` as an optional sidecar.

- GitHub release assets per platform: `okf` + `okf-mcp`, built with `server, cli, mcp,
  embed, vision, pdf, producer-sqlite`, for Windows x64, Linux x64, macOS arm64.
- ORT is loaded dynamically (`load-dynamic`, as embroider does), so one build serves CPU,
  CUDA and DirectML; the assets say which ORT version they expect.
- `okf --version --json` → `{ version, contract, features, ort, lbug }`. Silk checks it
  before it uses a binary it found on `PATH`.
- SHA-256 sums published with each release (Silk verifies a downloaded binary, and the
  download itself stays a user action).

**Acceptance.** Silk's integration CI downloads the tagged release asset, checks the sum and
`--version --json`, and runs the lane tests against it.

**Status (2026-12-01): done, released in okfgraph 0.18.1.** The GitHub release `v0.18.1` carries
`okfgraph-0.18.1-<target-triple>` archives for `x86_64-pc-windows-msvc` (zip),
`x86_64-unknown-linux-gnu` and `aarch64-apple-darwin` (tar.gz), each with `okf`, `okf-mcp`, the
`okfgraph_pdf` plugin, the licences and a README, plus a `.sha256` per archive and one
`SHA256SUMS`. They expect ONNX Runtime 1.31.1 (any 1.27+ loads). `okf --version --json` ships
too, and Silk's `silk-okf::binary` checks it. The acceptance runs in Silk's CI (`rust.yml`,
job `okf-live`, from Silk `465e3b3`): it downloads the Linux archive and `SHA256SUMS` of the
release `OKFGRAPH_REF` names, checks the sum, checks `okf --version --json` (the tag's version,
`okf-ops/1`, the `embed` feature), checks that version equals the `okfgraph` crate Silk links
(so `OKFGRAPH_REF` and that crate version move together), and runs `silk-okf`'s live gate
(`tests/okf_gate.rs`, 5 tests) against the binary. The gate runs no embed op, so the job
installs no ONNX Runtime. Green on its first run; the same gate also passes on Windows against
the Windows archive.

### OKF-11 (P1) — Versioning and pins

- Semver on the crate; the op contract (`okf-ops/N`) versions separately (OKF-3).
- MSRV 1.88 (same as macrame and Silk).
- Exact pins that must match Silk's, checked by a script in Silk's CI: `embroider` (lockstep
  with `silk-onnx-serve`, for lane B parity), `ort`, `bobine`, `mordant`, `rmcp` and `image`.
- A pin bump in OKFgraph that touches one of these is announced in `CHANGELOG.md` under a
  "Pins" heading, so Silk bumps in the same release cycle.

**Status (2026-12-01): done, gating.** Silk: `cargo xtask pins --okfgraph <Cargo.toml|lock>`
compares the six crates (`OKFGRAPH_SHARED` in `xtask/src/main.rs`); it reads both the
checked-out manifest and the `[dependencies.<name>]` shape crates.io ships. The
`pins (okfgraph)` step in Silk's `rust.yml` runs it against okfgraph's `Cargo.toml` at
`OKFGRAPH_REF` = `v0.18.1` and **gates** (Silk `035a52b`). okfgraph 0.18.1 carries the
`### Pins` heading in its CHANGELOG and a paragraph in `docs/release-gate.md`. All six match:
`embroider =0.16.1`, `ort =2.0.0-rc.13`, `bobine =0.10.1`, `mordant =0.11.0`, `rmcp =3.11.0`,
`image =0.25.10`. One build of Silk now resolves one reqwest (0.13.5), one embroider and one
ort. Because a lock cannot see features, the walk cuts the one edge `okfgraph -> embroider`
(silk-okf takes embroider's `registry` feature only) and prints why on every run.

### OKF-12 (P2) — Things that would make Silk's tools better

- `search` returns, per hit, the score parts (vector, keyword, recency, rerank), so Silk can
  explain a result to the model and the person.
- `traverse` with a depth limit and an edge-type filter, returning a small subgraph (nodes +
  edges) that Silk can draw.
- `changes_since { cursor }`: concepts changed since a cursor, so Silk's memory and recall
  can follow the graph without re-reading it.
- A dry-run flag on `delete`, `purge_deleted`, `supersede`, `import_files`, returning what
  would change. Silk shows it in the approval strip before a person allows the call.
- `okf serve --read-only` for a daemon that refuses all write ops (an agent that should
  only read a shared graph).

---

## 4. What Weave and Silk build on their side

| Piece | Where | Uses |
|---|---|---|
| `silk-okf::OkfDaemonManager` | Silk | OKF-1, -4, -6, -7, -10: find or start one daemon per canonical db path; leases; health watch; restart on crash |
| `silk-okf::lanes` | Silk | OKF-2, -8: build the settings file for lane A/B/C from what the node has wired; show the pins |
| Knowledge Graph node (`silk.knowledge_graph`) | Silk | form from the settings schema (OKF-8), lane and pin display, *Re-embed* with progress and cancel (OKF-5) |
| OKF tools (`okf_search`, `okf_read`, `okf_traverse`, `okf_update`, `okf_supersede`, `okf_delete`) | Silk | typed ops (OKF-3); floor from the op kind; dry-run preview where available (OKF-12) |
| `silk-onnx-serve` | Silk | built to OKF-8's external API document |
| Installer | Weave | OKF-10 release assets |

Silk links `okfgraph 0.18.1` with the `client` feature: a 0.17-era client sends no token, and a
0.18 daemon answers 401 on every route but `/health`. 0.18.1 is the release whose `embroider`,
`ort` and `reqwest` match Silk's, so the two never resolve a second copy.

Weave itself (outside Silk) does not link OKFgraph. Knowledge graphs reach the canvas only
through Silk's nodes.

---

## 5. Order of work

| Step | OKFgraph | embroider | Silk |
|---|---|---|---|
| 1 | OKF-1 feature split, OKF-3 typed ops + envelope + contract version, OKF-4 async client, OKF-6 basics, OKF-8 settings file + schema → **release 0.17.0** | `registry` feature → **0.16.0** | M-S0: `okfgraph` with `client`, now **0.18** (a 0.17 client sends no token and a 0.18 daemon answers 401); `vendored-okf-meta` not needed |
| 2 | OKF-8 lane documents and pin docs, OKF-9 producer behind its feature | — | M-S8: daemon manager, lanes, node, tools; lane A/B/C integration tests |
| 3 | OKF-5 job events, OKF-6 leases + idle exit, OKF-7 token → **0.18.0 (released 2026-11-30)** | — | before Silk v0.2.0 (Phase 5) |
| 4 | OKF-10 release binaries, OKF-11 pin script, embroider =0.16.1, reqwest 0.13 → **0.18.1 (released 2026-12-01)** | `ort` pinned exactly → **0.16.1** | `silk-okf` on 0.18.1, pin check gating; Phase 6 installer |
| 5 | OKF-12 | — | M-S10 and later |

---

## 6. Decisions

All questions are settled (2026-11-29):
- The feature names **`meta` / `client` / `store` / `producer-sqlite`** stand as proposed (OKF-1).
- **OKFgraph keeps thin Python wrappers.** `bindings/python` stays on `client-blocking`
  and is not retired with Python Silk: it may have other users, and it does not get in
  Weave's way. The feature split must keep it building.
- The model registry is an embroider **`registry` feature**, not a separate crate (OKF-2).
- The OKF-7 **token is on by default**; `--no-auth` opts out (OKF-7).
- The daemon gets **leases** plus `--idle-exit`, not idle exit alone (OKF-6).

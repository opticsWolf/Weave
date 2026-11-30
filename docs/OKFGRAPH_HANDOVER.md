# Handover: okfgraph integration (OKF items)

Written 2026-11-30. For the next agent picking up the okfgraph-for-Silk work.

## Where things are

| What | Path | Branch | Last commit |
|---|---|---|---|
| okfgraph (Rust core + Python wheel) | `D:\User\Documents\Rust\OKFGraph` | `dev_0.17.0` | `3747a38` OKF-5..7 |
| Weave (plan + dependency floors) | `D:\User\Documents\Python\Weave` | `dev_rustify` | `676ace5` plan status |
| The plan (source of truth) | `Weave/docs/OKFGRAPH_INTEGRATION_PLAN.md` | | one `**Status**` block per OKF item |

Read the plan's §5 phase table and the OKF-5/6/7 status blocks first. Then read okfgraph's
`CHANGELOG.md` `[Unreleased]` section and `docs/quickref.md` "Serve and clients".

## State

- **Done and released in 0.17.0:** OKF-1, OKF-2 (embroider 0.16.0), OKF-3, OKF-4, the OKF-6
  basics, and OKF-8.
- **Done on `dev_0.17.0` but not released:** the OKF-8 GGUF pin, OKF-9 (the SQLite producer),
  OKF-5 (jobs + SSE), OKF-6 (leases, `--idle-exit`, `POST /admin/shutdown`), and OKF-7 (the
  bearer token). OKF-7 is a **breaking** change, so these ship as **0.18.0**.
- **Not started:** OKF-10 (release binaries), OKF-11 (the pin script), OKF-12.
- **Silk side not checked** for OKF-6, 7 and 9. That needs Silk's daemon manager (M-S8).

## Likely next steps

1. **Release okfgraph 0.18.0.**
   - Bump `version` in `Cargo.toml` (and anything that echoes it, e.g. the
     `python/okfgraph/__init__.py` docstring).
   - Move `[Unreleased]` to `[0.18.0]` in the CHANGELOG.
   - Write `docs/release-notes-0.18.0.md`, modelled on 0.17.0's, and lead with the token break.
   - Release rule: **fast-forward `main` to the release commit, then put an annotated tag on
     main's HEAD**.
2. **Raise Weave's floor.** In `Weave/pyproject.toml` (`knowledge-cpu` / `knowledge-gpu`), set
   `okfgraph>=0.18.0`. Weave owns the dependency floors, so never set them in Silk or Veil.
3. Then do OKF-10 and OKF-11 (phase 4 in the plan).

## OKF-5..7 as built (key facts)

- **Jobs.**
  - `JOB_OPS` covers 7 ops; `COOPERATIVE_JOB_OPS` = reembed and import_files (they report
    progress and can be cancelled mid-run).
  - One job runs at a time. Writes over `/ops` answer 409 `JOB_IN_PROGRESS`, or
    `REEMBED_IN_PROGRESS` while a reembed runs.
  - The SSE stream is at `GET /jobs/{id}/events`.
  - The job-lane `import_files` works in batches of 16 (`ops::IMPORT_JOB_BATCH`).
  - **Known limits:**
    - `/mcp` tools are not refused while a job runs; they wait on the lock.
    - Non-cooperative jobs can be cancelled only while queued.
    - `JobEvents::next()` is pull-based, not a `Stream`.
- **Leases.**
  - `POST /leases`, `POST /leases/{id}/renew`, `DELETE /leases/{id}`; the TTL is 60 s.
  - `okf` and `okf-mcp --connect` hold a lease; `GET /health` does not count as activity.
- **Token.**
  - Lives in `<db>.serve.token` (0600, or an icacls ACL on Windows).
  - The discovery record `<db>.serve.json` gains `auth` and `token_file`.
  - Failures: 401 `AUTH_REQUIRED`, 421 `HOST_REFUSED`. Opt-outs: `--no-auth`, `--allow-remote`.
  - Clients find the token via `token_for(db)`, falling back to `OKFGRAPH_TOKEN`. Use
    `OkfClient::connect`, `blocking::connect`, or Python's `okfgraph.connect`.
- **Main code:** `src/server/mod.rs` (`guard`, `LeaseManager`, `JobManager::submit`,
  `job_events`, `serve_until`, `ServeOptions`), `src/client/{mod,blocking}.rs`,
  `src/ops/mod.rs` (`import_files_batched`), `src/cli/mod.rs` (serve flags),
  `src/mcp/mod.rs` (`--connect` token + lease), `python/okfgraph/client.py`.

## How to build and test (Windows)

- **Build environment** (needed for every cargo command):
  ```bash
  export OPENSSL_DIR='C:\vcpkg\installed\x64-windows' PATH="/c/vcpkg/installed/x64-windows/bin:$PATH"
  ```
- **ONNX Runtime:** set `ORT_DYLIB_PATH` to
  `D:\User\Documents\Python\Weave\.venv-dev\Lib\site-packages\onnxruntime\capi\onnxruntime.dll`.
  Otherwise `System32\onnxruntime.dll` (1.17) gets loaded and crashes any embedding path.
- **Python:** use `D:\User\Documents\Python\Weave\.venv-dev\Scripts\python.exe` and run it with
  `< /dev/null`.
  - `.venv-dev` is a disposable clone, so rebuild freely there.
  - Never touch the `developenv` env.
- **Targeted tests only** (the full suite takes 35–40 min):
  - `cargo test -q --features cli,server,mcp --lib`
  - `cargo test -q --features cli,server,mcp --test serve_lifecycle`
- **Lint matrix:** `cargo fmt --all -- --check` plus the CI's clippy feature matrix (see
  `.github/workflows/ci.yml`): `--no-default-features` with `meta`, `client`, `server`,
  `store,producer-sqlite` and `external`, then `--workspace --all-features`, all with
  `--all-targets -- -D warnings`. Also run `python scripts/check_client_tree.py` and
  `python scripts/check_contract_fixtures.py origin/main`.
- **Parity smokes:** `parity/tools/check_{client,jobs,mcp_connect,mcp_http}.py --listen
  127.0.0.1:<port>`, after `cargo build --features cli,server,mcp --bins`.
  - They need a Python `okfgraph` with the native module.
  - To test an edited `client.py`, copy the installed `okfgraph/` and `okfgraph.libs/` from
    `.venv-dev` into a scratch dir, overlay `python/okfgraph/client.py` and `errors.py`, and
    put that dir on `PYTHONPATH`.

## Rules the user has set

- Commit or push only when asked. Commit trailer:
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- No bash heredocs for code or escaped text, and never a bare `python -`. Put scripts in files;
  edit with the Edit/Write tools.
- **Never commit:**
  - okfgraph `docs/plan-agentic-graphrag-lessons.md`;
  - in Weave: `silk_test_v0*.json`, `test_v01.json`, `.okfgraph/`,
    `docs/AGENT_PROTOCOLS_ACP_AHP_REVIEW.md`, `docs/RUST_CORE_AND_GPUI_REVIEW.md`;
  - Silk's `tests/conftest.py` (an older local edit, not from this work).
- Before excluding "someone else's" changes, check who made them (file times, transcripts).
  The GPUI work in `1a25671` sat uncommitted for days because it was wrongly marked that way.
- Never `cargo update` Weave's `Cargo.lock`. Don't kill the user's processes. Don't spawn
  agents unless asked.
- The bobine checkout to use is `D:\User\Documents\Rust\bobine`; the `Python\bobine` one is
  stale.

# Handover: okfgraph integration (OKF items)

Written 2026-11-30, updated after the 0.18.0 release the same day, and again on 2026-12-01
(OKF-10 built, M-S6/M-S7 done, M-S8 started). For the next agent picking up the
okfgraph-for-Silk work.

## Where things are

| What | Path | Branch | Last commit |
|---|---|---|---|
| okfgraph (Rust core + Python wheel) | `D:\User\Documents\Rust\OKFGraph` | `dev_0.17.0`, 4 commits ahead of `main` (OKF-10) | `main` = `5cfe781`, tag `v0.18.0`; `dev_0.17.0` = `67fe742` |
| Weave (plan + dependency floors) | `D:\User\Documents\Python\Weave` | `dev_rustify` | floor `okfgraph>=0.18.0` brought over from the Orca branch (`b9d6fb2`) |
| Silk (Rust port) | `Weave/weave/plugins/silk` | `dev_rustify` | `5db880c` (M-S6 `silk-models` + M-S7 `silk-onnx-serve` done, with review fixes); Weave's submodule points at it |
| Silk M-S8 work | `D:\User\Documents\Python\silk-worktrees\ms8-okf`, `...\ms8-mcp` | `ms8_okf`, `ms8_mcp` (git worktrees of Silk) | in progress, not pushed |
| The plan (source of truth) | `Weave/docs/OKFGRAPH_INTEGRATION_PLAN.md` | | one `**Status**` block per OKF item |

Read the plan's §5 phase table first, then okfgraph's `docs/release-notes-0.18.0.md` and
`docs/quickref.md` "Serve and clients". Silk's side is `SILK_RUST_PLAN.md` §12 and §20.

## State

- **Released in 0.17.0:** OKF-1, OKF-2 (embroider 0.16.0), OKF-3, OKF-4, the OKF-6 basics, and
  OKF-8.
- **Released in 0.18.0 (2026-11-30):** the OKF-8 GGUF pin, OKF-9 (the SQLite producer), OKF-5
  (jobs + SSE), OKF-6 (leases, `--idle-exit`, `POST /admin/shutdown`), and OKF-7 (the bearer
  token, a **breaking** change). On PyPI (three abi3 wheels), crates.io and a GitHub release.
  Weave's `knowledge-cpu` / `knowledge-gpu` floor is `okfgraph>=0.18.0`.
- **Not run for 0.18.0:** the release gate's manual GPU parity matrix (also skipped for 0.17.0).
- **OKF-10 built, not released** (`dev_0.17.0`): `okf --version --json` and standalone
  `okf`/`okf-mcp` archives for Windows x64, Linux x64 and macOS arm64 with one SHA256SUMS.
  `release.yml` has a `workflow_dispatch` that builds and smokes them without publishing; its
  first run (46638230805, 2026-12-01) was green after two macOS fixes (the bundled OpenSSL
  dylibs' own install names, `install_name_tool -id`). The archives reach users with the next
  tagged release. `libokfgraph_pdf.dylib` still carries the CI build directory as its ID
  (harmless: the core loads it by path).
- **In progress:** OKF-11 (the pin check in Silk's CI). **Not started:** OKF-12.
- **Silk side not checked** for OKF-6, 7 and 9. That needs Silk's daemon manager (M-S8, in
  progress).
- **Dependencies around it (2026-12-01):** embroider 0.16.1 (exact `ort` pin; Silk pins
  `embroider =0.16.1`), bobine 0.10.2 (the same `ort` fix), macrame-db 0.22.1 (libsql with
  `core` alone, which took eight advisories out of Silk's lock).

## Likely next steps

1. **okfgraph OKF-11**: the pin check in Silk's CI (`rmcp =3.11.0`, `embroider =0.16.1`,
   `mordant 0.11`, `bobine 0.10`) and a "Pins" heading in okfgraph's CHANGELOG.
2. **Release okfgraph with OKF-10** (0.18.1 or 0.19.0, by the release rule below) so the
   binaries are attached; ask the owner first.
3. **Silk M-S8** (`silk-okf` + `silk-mcp`, being built in the worktrees above). M-S8 is where
   OKF-6/7/9 get their Silk-side checks, and lane B parity is re-run against a real
   `silk-onnx-serve`. Then M-S9a–d up to Silk v0.2.0.

Release rule for later releases: **fast-forward `main` to the release commit, push it, wait for
CI (it runs only on `main`), then put an annotated tag on main's HEAD**. The tag push publishes.
Hard-coded version checks live in `parity/tools/check_wheel.py` and `check_facade.py`.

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

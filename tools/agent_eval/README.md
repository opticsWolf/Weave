# D0 agent-operability baseline harness

D0 measures how well Silk's agent operates Weave nodes **before** the
`weave-declaration-2` changes (plan `docs/NODE_DECLARATION_AGENT_PLAN.md` §6, §7).

## Layout

- `tasks.json` — the fixed task set (10 tasks): prompts and the machine check each run is held to.
- `fixtures/sample.csv`, `fixtures/data.xlsx` — fixture files for the read/display tasks.
- `run.py` — orchestration, machine checks, static metrics, aggregation and raw results.
- `driver/` — a tiny Rust binary (`agent-eval-driver`) that runs **one** Silk agent prompt with
  `silk-tools`' graph toolbox against a spawned headless `weave-control`.
- `results/D0/` — raw JSON results (`runs.json`, `summary.json`, `static_metrics.json`, `setup.json`).

## Why Python + a Rust driver

`run.py` is Python because task definitions, graph/JSON assertions, aggregations and reports
are data work. The agent itself must run in Rust: Silk's graph toolbox (`silk-tools::graph_tools`),
agent loop (`silk-core`) and live model engine (`silk-models::GraphEngine`) are Rust crates.
`silk-cli run` builds Silk's default native toolbox (files/search/web) and never binds a
`GraphSlot`, and there is no one-shot CLI path with the graph toolbox without M7, so
`driver/src/main.rs` is the thinnest driver that binds the toolbox to a `WeaveControlClient`
and drives Silk's own model client. It changes no declarations, control API methods or Silk code.

## Run

Build the two binaries from the Weave worktree:

```sh
cargo build -p weave-host --bin weave-control
cargo build --manifest-path tools/agent_eval/driver/Cargo.toml --target-dir target --bin agent-eval-driver
```

Then from the repo root:

```sh
C:/Users/Main/AppData/Local/Python/developenv/Scripts/python.exe tools/agent_eval/run.py
```

Useful flags: `--static-only` (no LLM), `--runs 3`, `--tasks id,id`, `--provider`, `--model`,
`--base-url`, `--api-key-env`, `--temperature`, `--max-rounds`, `--timeout`.
The model defaults to the endpoint/model selected in `~/.weave/silk/model_endpoints/*.json`.

# Archive — the Qt/Python tree

Everything here describes the **retired** PySide6/Python Weave (`weave/`, `weave_lint/`, the Qt
canvas host, `python -m weave.control`): its architecture, its refactor plans, its node authoring
rules and its findings. The code it describes lives on the annotated tag **`legacy-qt-v0.1`**, and
nothing here is a guide to the current Rust tree — `crates/`, `apps/weave-gpui`, `sdk/`.

Each file opens with a one-line archive banner. The path prefixes it quotes (`rust/…`, `weave/…`)
are the layout of its own time: `docs/analysis/` and this folder are excluded from the `doc-drift`
CI guard in `.github/workflows/checks.yml` for exactly that reason.

Current documentation starts at [`../RUST_MASTER_PLAN.md`](../RUST_MASTER_PLAN.md) (the Rust
roadmap), [`../PYTHON_SDK.md`](../PYTHON_SDK.md) (writing a node in Python) and `../../README.md`.

## What is here, and why it stopped

| File | Era | Superseded by |
|---|---|---|
| `REFACTOR_HANDOVER.md` | Qt app, 2026-07 | The Rust tree wholesale: `crates/weave-core`, `crates/weave-view`, `crates/weave-control` |
| `HEADLESS_CLI_PLAN.md` | Qt app, 2026-07 | `weave-control` / `weave-dev serve` (both native, `--tcp` or stdio) |
| `PERF_REFACTOR_PLAN.md` | Qt app, 2026-07 | `rayon` evaluation in `weave-core::engine`; the Python profiler harness is gone |
| `WIDGET_INTERACTION_PLAN.md` | Qt widgets, 2026-07 | `weave-view`'s gesture state (toolkit-free canvas) |
| `WIDGET_INTERACTION_IMPL.md` | Qt widgets, 2026-07 | as above (the implementation log of the plan) |
| `HOT_RELOAD_PLAN.md` | Python plugins, 2026-08 | `weave-plugin`'s manifest hot reload + `weave-provider` |
| `SESSION_PERSISTENCE.md` | Qt app, 2026-08 | `session.save` / `session.load` RPCs, `app.request_relaunch` |
| `TASK_TRACKER_PLAN.md` | Python Silk, 2026-07 | `silk-ledger` (Rust Silk) |
| `QT_TEST_SEGFAULT_FINDINGS.md` | Qt test suite, 2026-07 | nothing to fix: the suite itself is retired |
| `RULES_FINDINGS_BROAD_SCAN.md` | Python linter, 2026-07 | `crates/weave-lint` / `crates/weave-lint-rust` |
| `RULES_FINDINGS_POLICY_RESOLUTION.md` | Python linter, 2026-07 | `weave-core`'s binding policy, ported |

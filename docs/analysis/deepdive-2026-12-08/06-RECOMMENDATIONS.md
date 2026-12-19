# 06: Recommendations (prioritised backlog)

**Effort key:**

| Code | Effort |
|---|---|
| S | ≤ ½ day |
| M | 1–3 days |
| L | 1–2 weeks |

**Priorities:**
- **P0:** do now. Security, or silent loss of a guarantee.
- **P1:** next. Removes the largest maintenance and performance costs.
- **P2:** opportunistic.

## P0

| # | Item | Repo | Effort | Refs |
|---|---|---|---|---|
| P0-1 | **Harden the TCP control server:**<br>- loopback-only unless `--allow-remote`;<br>- per-launch token on the first message;<br>- reject HTTP-looking lines and close;<br>- line-length and connection caps;<br>- `plugins.*` and `silk.*` off on TCP by default. | Weave | M | [05 §3.1](05-CROSS-CUTTING.md#31-tcp-control-plane) |
| P0-2 | **Fix Silk's cross-repo CI gates:**<br>- sparse paths `Cargo.lock` and `crates/weave-contracts/contracts`;<br>- drop `continue-on-error`;<br>- fail when the files are missing;<br>- fix the `xtask` fallback path (`main.rs:326`). | Silk | S | [04 §9](04-SILK-FINDINGS.md#9-ci-and-cross-repo-gates) |
| P0-3 | **Close the sandbox create-before-verify gap:** `O_NOFOLLOW` / `FILE_FLAG_OPEN_REPARSE_POINT` in `open_write`, plus a test with a planted symlink. | Silk | S | [04 §4.2](04-SILK-FINDINGS.md#42-create-before-verify-gap-m-security) |
| P0-4 | **Cache method specs:** a `LazyLock` map, with `spec(name)` used in `call` and `dispatch`. | Weave | S | [03 §2.1](03-WEAVE-FINDINGS.md#21-per-request-spec-rebuild) |

## P1

| # | Item | Repo | Effort | Refs |
|---|---|---|---|---|
| P1-1 | **Remove the Python tree from Silk `dev_rustify` and `main`:**<br>- delete `functions/`, `nodes/`, `widgets/`, `tests/`, `__init__.py`, `pyproject.toml`, `weave-plugin.toml`, `checks.yml`;<br>- rewrite the README;<br>- archive the Python-era docs;<br>- state that `silk-core/tests/parity/scenarios.json` is frozen. | Silk | M | [04 §1](04-SILK-FINDINGS.md#1-the-python-tree-is-still-shipped) |
| P1-2 | **Bring Weave CI to Silk's level:**<br>- `cargo fmt --check`;<br>- workspace clippy;<br>- `cargo test --workspace --exclude weave-gpui`;<br>- the GPUI `shell` / `silk_shell` / `remote` / `theme` suites;<br>- `cargo-deny`. | Weave | M | [05 §2.1](05-CROSS-CUTTING.md#21-weave-githubworkflowsrust-ciyml) |
| P1-3 | **Centralise dependency pins:** gpui-kit, lace-gpui, lace-widgets, wasmtime and serde as exact pins in Weave's `[workspace.dependencies]`, matching Silk. | Weave | S | [05 §5](05-CROSS-CUTTING.md#5-dependency-pins-and-workspace-hygiene) |
| P1-4 | **Break up `Control::dispatch`:**<br>- a `Method` trait with one type per family;<br>- a registry, which also removes the spec rebuilds;<br>- split `Session` into capability traits. | Weave | L | [03 §2.2](03-WEAVE-FINDINGS.md#22-controldispatch-and-the-fat-session-trait) |
| P1-5 | **Take side effects out of `WeaveWindow::render`.** Move edit commits and dock sync into event handlers or `cx.defer`. | Weave | M | [03 §6.2](03-WEAVE-FINDINGS.md#62-side-effects-in-render-m-bug-prone) |
| P1-6 | **Unify the TypeScript guest runtime.** Generate the template from `sdk/ts` or depend on it, and add a scaffold-and-conform test. | Weave | M | [05 §1 D1](05-CROSS-CUTTING.md#1-duplication-across-crate-and-repo-boundaries) |
| P1-7 | **Make the `weave:fn` hosts consistent:**<br>- a shared conformance fixture run in both CIs;<br>- trap classification by `wasmtime::Trap` code, not text. | Both | M | [05 §1 D2](05-CROSS-CUTTING.md#1-duplication-across-crate-and-repo-boundaries) |
| P1-8 | **Rename the Python SDK import package** from `weave` to `weave_node` (it collides with PyPI `weave`). Remove `weave/sdk/rust.py` in favour of `weave-dev`. | Weave | S–M | [03 §9](03-WEAVE-FINDINGS.md#9-sdkpython-weave-node-py) |
| P1-9 | **Docs pass:**<br>- `rust/` → root paths;<br>- remove the Python references in comments (about 80);<br>- fix the kind and node counts;<br>- archive Qt-era plans;<br>- add a CI grep guard. | Both | M | [05 §4](05-CROSS-CUTTING.md#4-documentation-drift) |
| P1-10 | **Split `AgentLoop::rounds` into phases** (`call_model`, `run_tools`, `settle`), each returning `Next`. | Silk | M | [04 §2](04-SILK-FINDINGS.md#2-silk-core) |
| P1-11 | **One sidecar and process-tree layer:**<br>- move `OnnxSidecarManager` beside `LlamaPoolManager` (in `silk-models`, or a new `silk-sidecars` crate);<br>- one process-tree implementation;<br>- split `llama_pool::actor_with`. | Silk | L | [04 §4.3, §5, §6](04-SILK-FINDINGS.md) |

## P2

| # | Item | Repo | Effort |
|---|---|---|---|
| P2-1 | Split `Engine` into `Topology` / `Scheduler` / `ShapeHost` / `ParamStore` behind the existing façade. Add a `HashMap` uid index. Compact tombstones. | Weave | L |
| P2-2 | Split `WeaveWindow` into `CanvasPane`, `InspectorPane`, `EditBuffer`, `MenuController` and `DockHost` entities. Use a typed `FieldKey`. | Weave | L |
| P2-3 | Move the catalog composition out of `weave-control` (a `weave-host` crate, or default features off). | Weave | M |
| P2-4 | Make `weave-provider` depend on `weave-contracts`, not the guest SDK. Put shared declaration helpers (D3/D4) in a dependency-free crate. | Weave | M |
| P2-5 | Rewrite `#[derive(Node)]` as parse-to-IR (`darling`) and then generate. Removes the 630-line `expand`. | Weave | M |
| P2-6 | `manifest.rs::parse` → serde derive plus a separate `validate()`. | Weave | S–M |
| P2-7 | Bounded or coalescing live-effect channels for non-Silk kernels. | Weave | S |
| P2-8 | Hook plumbing: one `HookKind`-parameterised path per layer (D5). | Weave | M |
| P2-9 | Silk node clone families: a generic loader kernel and a descriptor-node macro. Plus the `silk-mcp` `paged_list::<T>` and `silk-gpui` `BackendBound<T>` helpers. | Silk | M |
| P2-10 | A generic SSE stream for providers (`providers.rs`). | Silk | S–M |
| P2-11 | `SilkRuntime.rt` → `pub(crate)`. Make `shutdown_blocking` safe on runtime threads. Gate `silk-core::fake` and `silk-models::testing` behind a `testing` feature. | Silk | S |
| P2-12 | `strum` derives for enum string tables (D10). | Both | S |
| P2-13 | Small dedups: `native_decl`, `table()`, `kind_of`, `glyph`, `model_stem`, the `compile_m7*` test helpers. | Both | S |
| P2-14 | `onnx-serve` routes: a `ModelRef` extractor to merge the `view_*` routes. | Silk | S |
| P2-15 | Measure coverage (`cargo llvm-cov`) on both workspaces and publish it in CI. | Both | S |

## Suggested sequencing

1. **Week 1:**
   - P0-1 to P0-4;
   - P1-2 and P1-3, so that CI then catches regressions from the refactors;
   - P1-8.
2. **Week 2:**
   - P1-1, the Silk Python removal, which also cleans up every CodeRadar ranking;
   - P1-9 docs;
   - P1-6 and P1-7.
3. **Weeks 3–4:**
   - P1-4 (`dispatch`), P1-5 (`render`), P1-10 (`rounds`) and P1-11 (sidecars), behind the now-complete CI.
4. **Later:** P2 items, as files are touched.

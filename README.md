<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banner-dark.svg">
  <img alt="Weave" src="assets/brand/banner-light.svg" width="100%">
</picture>

# Weave

[![Version](https://img.shields.io/github/v/tag/opticsWolf/Weave?sort=semver&label=version&labelColor=1A1330&color=4B2FE0)](CHANGELOG.md)
[![License: AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-A440EA?labelColor=1A1330)](LICENSE)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-EE3F7F?labelColor=1A1330&logo=rust&logoColor=white)](#requirements)
[![Platforms: Windows, macOS, Linux](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-FF7A45?labelColor=1A1330)](#requirements)
[![Rust CI](https://img.shields.io/github/actions/workflow/status/opticsWolf/Weave/rust-ci.yml?branch=main&label=rust-ci&labelColor=1A1330)](https://github.com/opticsWolf/Weave/actions/workflows/rust-ci.yml)
[![SDK checks](https://img.shields.io/github/actions/workflow/status/opticsWolf/Weave/checks.yml?branch=main&label=sdk%20checks&labelColor=1A1330)](https://github.com/opticsWolf/Weave/actions/workflows/checks.yml)
[![Website](https://img.shields.io/badge/website-Weave-7A5CFF?labelColor=1A1330)](https://opticswolf.github.io/Weave/)

**Weave** is a native Rust visual node-graph workspace and compiler. Build a
pipeline by wiring typed ports in a window built on [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui),
then run it on `weave-core`'s dataflow engine, or hand it to `weave-dev` and
compile the graph into a standalone artifact. There is no Python and no Qt in
the core: the window, the engine and the standard library are Rust. Agents such
as **Silk** ship as plugin sets and are never linked into the window.

- 🧩 **Node graph canvas** — GPUI window, minimap, search, node groups, sixteen node themes, undo
- ⚙️ **Dataflow engine** — `weave-core`: dirty propagation, lazy pull, caches, parallel scheduling, no GUI
- 🎛️ **Control API** — `weave-control`: the same graph driven over JSON-RPC or MCP, in process, over TCP or stdio
- 📦 **Pinned sidecars** — `llama-server`, `okf` and `canette` fetched from a manifest with SHA-256 pins, never bundled
- 🔌 **Plugin sets** — Rust compiled-in kernels, service-mode children, WASM components, native libraries, child processes, and Qt-free Python workers
- 🏗️ **Native graph compiler** — `weave-dev compile` turns a `.weave` graph into an `exe`, `lib`, node plugin, WASM component or app
- 🤖 **Native agent UI** — `weave-agent-ui 1.0-draft`: transcript, composer, decision, run-queue and agent-body surfaces on Lace, driven over plugin RPC namespaces by plugins such as [Silk](https://github.com/opticsWolf/Silk)

## Requirements

- [Rust](https://rustup.rs/) — the workspace MSRV is **1.100** and it uses
  edition 2024. Stable current is what CI builds with.
- A GPU-capable desktop for the window (GPUI renders through Metal on macOS,
  Vulkan/DX12 on Windows, Vulkan on Linux). Everything headless — `weave-dev`,
  `weave-control`, the engine — builds and runs without GUI system libraries.
- **No Python** is required to build or run Weave. The optional Python worker
  SDK is a separate, dependency-free package (see [Plugins](#plugins)).

## Quick start

```bash
git clone https://github.com/opticsWolf/Weave.git
cd Weave

cargo run -p weave-gpui --features plugins-wasm
```

`weave-gpui` is the app: a canvas and node forms over the control API
(`weave-view`), in process or over TCP. The `plugins-wasm` feature is what a
release ships with: it enables the plugin host (`--plugins ROOT`) and WASM
component plugin sets. Drop it, or drop WASM, for a smaller build:

```bash
cargo run -p weave-gpui                         # native kernels only
cargo run -p weave-gpui --features plugins      # + plugin sets, no WASM
```

The plugins in `~/.weave/plugins` load at start (`--no-plugins` turns that
off). Right-click the canvas and choose **Plugins** to see them, allow what
they ask for, load and unload them, or install one from the catalog.

Silk and other agents load the same way, or from `--plugins ROOT`; no
`silk-*` crate is linked into the window. Build the developer CLI, and the app
in release:

```bash
cargo build --release -p weave-dev
cargo build --release -p weave-gpui --features plugins-wasm
```

`weave-dev` is the CLI used below; put `target/release/` on `PATH`, or call
it by path. The workspace's `default-members` leave `apps/weave-gpui` out, so a
headless host can still run `cargo build` and `cargo test` at the workspace
root without GUI system libraries.

## Native graph compiler

`weave-dev compile` analyses a saved `.weave` graph and builds it into a
standalone artifact, linking only the kernel crates the graph actually uses:

```bash
weave-dev compile graph.weave --target exe            # a headless executable
weave-dev compile graph.weave --target lib            # a shared library
weave-dev compile graph.weave --target node           # a weave-native plugin set
weave-dev compile graph.weave --target wasm           # a WASM component
weave-dev compile graph.weave --target app            # a standalone GPUI app
```

A kind that a `--plugin-root <DIR>` set serves from its plugin host is carried
by `--target app` alone: the required plugin sets are copied to `<out>/plugins/`
beside the window and verified by SHA-256. Headless targets refuse hosted
plugin kinds. Other useful flags are `--out`, `--name`, `--check` (validate
and plan only), `--emit-project <DIR>` (write the generated crate without
building), `--debug` and `--json`. Builds go to `~/.weave/cache/compile-target`
unless `--target-dir` says otherwise.

A refused graph exits `2` with `WC001`–`WC005` diagnostics; `0` is clean and
`1` is an error finding or a failed build.

## Sidecars

Local inference and document ingestion stay **out of the binary** and out of
the build: a graph talks to external sidecar processes discovered at runtime, or
to copies in a sibling `sidecars/` folder. `packaging/sidecars.json` pins each
release by platform, archive format and 64-hex SHA-256 — `llama-server`
(GGUF, llama.cpp `b11361`, in Vulkan, CUDA 12, Metal and CPU builds), `okf`
(OKFgraph `v0.21.1`) and `canette` (the lean session-only server from the same
OKFgraph release).

```bash
weave-dev sidecar list                       # the pinned releases for this platform
weave-dev sidecar status                     # what this machine has, and whether it still verifies
weave-dev sidecar verify --strict            # check the manifest itself (--strict fails on a PENDING_PIN row)
weave-dev sidecar install llama-server       # fetch, verify the SHA-256, then place it in <dir>/<sidecar>/
weave-dev sidecar install all --backend vulkan
```

Nothing is installed unless the hash matches, and an unpinned entry is refused.
The default target is `~/.weave/silk/bin`; `--dir`, `--manifest`, `--platform`,
`--source` and `--force` adjust that.

## Plugins

A plugin set is a folder with a `weave-plugin.toml` (manifest `weave-plugin
1.3`, with optional `[[port_type]]` declarations) and the declarations its
nodes expose (`weave-declaration-2`). Weave loads four kinds, all through the
same declaration contract (`weave-node 2.0`):

| Kind | Built with | Notes |
|---|---|---|
| **Compiled-in kernels** | `sdk/rust/weave-node` | Rust, in process; `plugins/*` are examples |
| **WASM components** | `sdk/rust/weave-node`, target `wasm32-wasip2` | run on wasmtime, loaded with `--plugins-wasm` |
| **Native libraries** | `sdk/c`'s `weave_node.h`, or `sdk/rust/weave-node --features library` | `dlopen`ed into the process, in any language |
| **Child processes** | `sdk/ts`, `sdk/python`, `sdk/rust/weave-node --features process` | ordinary or `mode = "service"`; survives a crash; optional shared memory |

Child-process sets can declare an RPC namespace (`[plugin] rpc = "silk"`),
`requires` other sets, ask for `control` access back to the host, and declare
native UI surfaces through `weave-agent-ui/1`.

[`sdk/README.md`](sdk/README.md) is the guide to all four, and to the WIT
contracts they answer to.

The Rust SDK is one crate that builds to any of those — a WASM component, a
native library, a child process or a compiled-in kernel:

```bash
weave-dev scaffold rust my-set          # writes a node set to start from
cd my-set && weave-dev check .          # manifest, declarations and source
weave-dev build . --target wasm         # build it
weave-dev conform .                     # run its examples in the harness
```

### Python worker SDK

Python nodes are **Qt-free** and optional: `sdk/python` is a standalone,
dependency-free distribution that speaks `weave-declaration-2` and
`weave-node 2.0`, so a node file written against it runs in any host that does —
`weave-gpui`, `weave-control`, or a Python process of your own.

```bash
pip install ./sdk/python                # from a checkout
weave-node-py --help                    # the worker
```

`requires-python >= 3.10`, and nothing else is installed; NumPy, when it is
already there, only adds array ports. The packaging bundle contains **no Python
runtime, no interpreter DLL and no `site-packages`** — a Python set runs in a
worker on the app's own runtime (`runtime/python` and `runtime/site-packages`
next to the executable) or under a Python you name with `--python`.

Contracts, tiers and the lint rules are in
[`docs/PYTHON_SDK.md`](docs/PYTHON_SDK.md) and
[`docs/WRITING_A_PLUGIN.md`](docs/WRITING_A_PLUGIN.md); the node rulebook is
[`docs/WEAVE_LINTER_RULEBOOK.md`](docs/WEAVE_LINTER_RULEBOOK.md).

### TypeScript and C

The other two process-and-library SDKs need nothing installed:

```bash
node sdk/ts/examples/gain/nodes.ts     # a node kind, no build step: Node strips the types
cd sdk/c/examples/gain && cmake -S . -B build && cmake --build build   # a shared library
```

`sdk/ts` is `@opticswolf/weave-node`, the `weave-node 2.0` stdio binding in
typed TypeScript with **no runtime dependencies**; `sdk/c` is `weave_node.h` (a
byte-for-byte copy of the contract, held by `cargo test -p weave-contracts`) and
a CMake example for C and C++. Both, with the Rust and Python paths and the
WIT contracts, are documented in [`sdk/README.md`](sdk/README.md).

## Repository layout

```
Cargo.toml                  the workspace; apps/weave-gpui is out of default-members
Cargo.lock                  the resolved dependency graph, in the workspace
THIRD_PARTY_NOTICES.md      licences of the code Weave ports and links
apps/weave-gpui/            the window: canvas, node forms, themes, docks
crates/
├── weave-core/             the dataflow engine: graph, dirty propagation, lazy pull, caches
├── weave-control/          the control API: JSON-RPC and MCP, in process, TCP or stdio
├── weave-host/             the host composition root: the full catalog and the `weave-control` binary
├── weave-provider/         out-of-process and out-of-build providers: WASM, native, child process
├── weave-view/             what the canvas needs from a session, local or over TCP
├── weave-chart/            charts: view, layout, drawing, and saving as PNG or SVG
├── weave-component/        controls a plugin describes: reading, checking, drawing as shapes
├── weave-dev/              the node developer CLI and the graph compiler
├── weave-agent-ui/         native agent surfaces (`weave-agent-ui/1`) over plugin RPCs
├── weave-stdlib/           the standard node library
├── weave-array/            the array buffer and dtype layer
├── weave-nodes-array/      array, statistics and signal kernels, in Rust
├── weave-nodes-table/      table kernels (Excel Reader, Excel Writer, Table View), in Rust
├── weave-contracts/        the declaration and manifest contracts, typed
├── weave-plugin/           plugin set discovery and `weave-plugin.toml`
├── weave-lint/             tier 1: lint node declarations (WV rules)
├── weave-lint-rust/        tier 3: Weave's rules plus clippy over a Rust crate
└── weave-gpui-ext/         the extension registry the window renders nodes from
plugins/                    example sets: demo-kernels, veil-kernels; component-lab to test plugin controls
sdk/                        the plugin SDKs, one per language (see sdk/README.md)
├── rust/weave-node/        the Rust guest SDK: WASM, native library, process, compiled in
├── python/                 the Qt-free Python worker SDK and its linters
├── c/                      weave_node.h and a CMake example, for C and C++
└── ts/                     @opticswolf/weave-node: TypeScript over stdio
bench/                      bench.py, the engine benchmark driver
packaging/                  sidecars.json (pinned SHA-256s), per-platform staging and installers
docs/                       plans, the rulebook, the node contracts, change notes
weave_lint/                 the node state manifest the declaration linter checks against
weave/resources/            icons and assets the window loads
```

## Testing

From the repository root:

```bash
cargo test                                   # the default-members, headless
cargo test -p weave-gpui --test app_shell    # the app's own shell tests
cargo test -p weave-agent-ui                 # native agent surfaces (Silk is a plugin set)
cargo clippy --workspace --all-targets --no-deps -- -D warnings
```

The Python SDK has its own suite, run from `sdk/python` with `PYTHONPATH=src`:
`python -m unittest discover -s tests -v`. The TypeScript one needs no install:
`node --test sdk/ts/tests/worker.test.mjs`.

## The retired Python/PySide6 codebase

Weave was a PySide6 framework through `v0.1`. That tree — the Qt canvas, the
`widgetcore` widget toolkit, `weave_lint`'s Python rules and the Silk
submodule — is no longer on `main`; it is archived, whole, on the git tag
**`legacy-qt-v0.1`**:

```bash
git worktree add ../weave-legacy legacy-qt-v0.1
```

Nothing in the current tree imports it, and the archive is kept for reference
only — bug fixes land on the Rust tree.

## License

[GNU Affero General Public License v3.0 (AGPL-3.0-only)](LICENSE); full text in
[`LICENSES/AGPL-3.0-only.txt`](LICENSES/AGPL-3.0-only.txt).

Code ported from other projects keeps its own licence alongside, listed in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md). The pinned
sidecars are fetched at install time and keep their upstream licences
(`llama-server` is MIT, `okf` is AGPL-3.0-only), as does Silk
([its own LICENSE](https://github.com/opticsWolf/Silk/blob/main/LICENSE)).

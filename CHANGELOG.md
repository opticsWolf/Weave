# Changelog

All notable changes to Weave are recorded in this file. Version numbers refer
to the Weave workspace and its `weave-gpui` / `weave-dev` binaries.

## 0.3.0 (2026-12-22)

### Node declarations and agent contracts

- `weave-declaration 2.0` is stable: one declaration source per node, stable
  choice tokens, computed `trigger` and `availability`, and a compact index
  from `graph.kinds`.
- `weave-node 2.0` is stable across the WIT world, the C ABI, the process
  frames and the Rust, Python, TypeScript and C SDKs.
- `weave-plugin 1.3` adds `[[port_type]]`, so plugins can declare their own
  typed handles (for example Brocart's `okf_graph`) and have them registered in
  the engine's type registry on load.
- `dirpath_list` is a built-in `weave-core` port type.
- `weave-control 1.1` draft adds `kind.describe`, `kind.preview` and
  `types.describe` (behind `WEAVE_CONTRACT_DRAFTS`), including plugin-declared
  port types, dynamic facts and shape docs.
- `weave-lint` Tier 1 and Tier 2 checks ship with `--require-docs` and
  `--run-examples`.
- All 75 bundled declarations are documented, with examples and effects; the
  documentation baseline has zero remaining gaps.

### Plugin host hardening

- Plugin host service mode, detached computes, the control channel, and
  asynchronous plugin-to-plugin RPC routing.
- Non-blocking cancel queue, bounded worker pools with FIFO events, safe
  `swap` pause/resume, multi-slot pending exchanges, explicit `"error": null`
  handling, and MCP underscore routing.

### Native agent UI

- New `crates/weave-agent-ui`: the `weave-agent-ui 1.0-draft` contract and
  native Lace surfaces (transcript, composer, decisions, run queue, agent
  body) over plugin RPC namespaces, built on **Lace-gpui v0.5.1**.

### Silk plugin decoupling

- Silk is a plugin set, not compiled into Weave: `crates/weave-silk` and the
  `weave-gpui` `silk` feature are removed, along with `WC006` and the V6 Silk
  class table.
- `weave-dev compile --target app` carries required plugin sets to
  `plugins/` beside the compiled app, with SHA-256 verification.

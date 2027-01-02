// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Weave's native agent surfaces (`weave-agent-ui/1`,
//! OKFGRAPH_SESSION_AND_PLUGIN_PLAN §7.6, §9.1–§9.5).
//!
//! A plugin that declares `ui.contract = "weave-agent-ui"` and a set of
//! surfaces gets Weave's own views for them, bound to its RPC namespace:
//!
//! - `transcript` — Lace's `TranscriptView`, paged in from `history.page`,
//!   grown by the node's detached `transcript` stream, large tool output
//!   fetched with `blob.get` in bounded chunks ([`transcript`]).
//! - `composer` — Lace's `PromptComposer` on `prompt.submit` / `prompt.cancel`.
//! - `decisions` — Lace's decision cards on `decision.list` /
//!   `decision.resolve` and the node's `decisions` display.
//! - `run_queue` — every agent run and its access rows on Lace's item views
//!   (`run.list`, `run.action`, `grant.list`, `grant.set`).
//! - `agent_body` — a compact canvas body: live status, latest output and
//!   quick actions.
//!
//! A surface Weave doesn't know becomes a named fallback dock and a report
//! line; every plugin control falls back to the host's opaque control and a
//! report line — never silently ([`surfaces`]).
//!
//! The crate depends on no `silk-*` crate. Everything that talks to a plugin
//! goes through [`AgentUiClient`]: the control server's plugin RPC router in
//! the app ([`client::HostClient`]), or the in-memory [`fake::FakeAgentPlugin`]
//! in tests.

pub mod client;
pub mod fake;
pub mod files;
pub mod live;
pub mod state;
pub mod surfaces;
pub mod transcript;
pub mod views;

pub use client::{AgentUi, AgentUiClient, ClientError, HostClient};
pub use surfaces::{
    Placement, Planned, Refused, ReportLine, SurfacePlan, native_surface_names, typed_answer_namespaces,
};
pub use transcript::{BlobCache, TranscriptBinding, TranscriptSink};
pub use views::{register, register_from_plugins_list};

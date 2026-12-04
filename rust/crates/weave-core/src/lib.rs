// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-core
//!
//! The Weave dataflow engine in Rust: the semantics of
//! `weave/engine/dataflow.py` (`DataFlowCore`) and `headless.py`, with no
//! Python and no GUI.
//!
//! * [`value`] -- what flows: native values plus opaque host objects.
//! * [`types`] -- port types, wire compatibility and casts
//!   (`PortRegistry`).
//! * [`node`] -- a node is a [`node::NodeSpec`] (ports, parameters) plus
//!   a [`node::Kernel`] (`compute`).
//! * [`engine`] -- dirty propagation, lazy pull, states, caches, errors;
//!   evaluation split into prepare / run / finish so compute can run on
//!   any thread; [`engine::Engine::run_parallel`].
//! * [`topo`] -- closure, topological order, levels (`graph.py`).
//! * [`kernels`] -- native kernels and the catalog graph files use.
//! * [`serial`] -- the `weave-headless-1.0` graph file format.
//! * [`fence`] -- evaluations in flight, as tokens that release on drop.
//! * [`history`] -- undo/redo with fence-aware macros, merging and the
//!   clean mark (`canvas/undo_manager.py`), with the clock in the host.
//! * [`document`] -- edits as engine operations with inverses, node
//!   layout, and the history over them (`canvas/undo_commands.py`).
//! * [`bindings`] -- parameter surfaces: the panel-mirror semantics
//!   (`panel/mirror_*`) without widgets.
//! * [`declaration`] -- what a node is, as data: ports, the control
//!   schema, structure keys, metadata, capabilities, state version
//!   (manifest P1); what `weave-lint` checks and front ends render.
//!
//! The `weave-py` crate wraps this as the Python module `weave_rs`.
//!
//! ```
//! use weave_core::{engine::Engine, kernels::Catalog, value::Value};
//!
//! let catalog = Catalog::builtin();
//! let mut eng = Engine::new();
//! let make = |eng: &mut Engine, kind: &str| {
//!     let e = catalog.get(kind).unwrap();
//!     eng.add_node(&e.spec, (e.make)())
//! };
//! let a = make(&mut eng, "weave.core.constant");
//! let mul = make(&mut eng, "weave.math.arithmetic");
//! eng.set_param(a, "value", Value::Float(21.0)).unwrap();
//! eng.set_param(mul, "op", "Multiply (A * B)".into()).unwrap();
//! eng.set_param(mul, "B", Value::Float(2.0)).unwrap();
//! // A constant's output is untyped ("any" = Generic), which the canvas
//! // rule would refuse into a Float input; headless wiring does not check.
//! eng.connect(a, "out", mul, "A", false).unwrap();
//! assert_eq!(eng.request(mul, "result").unwrap(), Value::Float(42.0));
//! ```

/// The array layer, shared with the guest SDK (`weave-array`).
pub use weave_array::array;
pub mod bindings;
pub mod budget;
pub mod declaration;
pub mod document;
pub mod engine;
pub mod fence;
/// The Arrow C Data Interface (`weave-array`).
pub use weave_array::ffi;
pub mod history;
pub mod kernels;
pub mod node;
pub mod serial;
pub mod topo;
pub mod types;
pub mod value;

pub use bindings::{BindingError, BindingEvent, Bindings, ParamView, SurfaceId, SurfaceKind};
pub use document::{DocError, Document, Factories, NodeFactory, NodeMeta, NodeSnapshot, Op};
pub use engine::{DetachedRun, Engine, EngineError, Event, Job, NodeId, Pulled, Swap, SwapError};
pub use fence::{Fence, FenceToken};
pub use history::{Change, Coalesce, History, HistoryConfig, HistoryEvent, Kind, Pushed};
pub use node::{
    Context, DetachedOutcome, Kernel, KernelError, KernelOutput, LiveEffect, LiveFrame, LiveHandle, NodeSpec,
    NodeState, Role,
};
pub use value::{Value, ValueMap};

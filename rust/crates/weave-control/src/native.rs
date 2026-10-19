//! A session that owns its engine and document: a Rust-only Weave (the
//! `weave-control` binary, a GPUI host) serves the control API with no
//! Python in the process.

use std::sync::Arc;
use std::time::Instant;

use serde_json::Value as J;
use weave_core::declaration::Declaration;
use weave_core::document::{Document, NodeFactory};
use weave_core::engine::Engine;
use weave_core::kernels::Catalog;

use crate::{GraphFn, RpcError, Session};

/// An engine and a document of its own, built by `factory`.
pub struct NativeSession {
    pub engine: Engine,
    pub document: Document,
    /// The kinds a client can place, as declarations.
    pub declarations: Vec<Declaration>,
    started: Instant,
}

impl NativeSession {
    /// Over the native catalog: the kernels compiled into the core.
    pub fn with_catalog() -> Self {
        let catalog = Catalog::builtin();
        let declarations = catalog
            .kinds()
            .into_iter()
            .map(|kind| Declaration::from_spec(kind, &catalog.get(kind).expect("listed").spec))
            .collect();
        Self::new(Arc::new(catalog), declarations)
    }

    pub fn new(factory: Arc<dyn NodeFactory>, declarations: Vec<Declaration>) -> Self {
        let mut engine = Engine::new();
        engine.record_events(true);
        NativeSession { engine, document: Document::new(factory), declarations, started: Instant::now() }
    }
}

impl Session for NativeSession {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError> {
        f(&mut self.engine, &mut self.document)
    }

    fn kinds(&mut self) -> Result<Vec<J>, RpcError> {
        Ok(self.declarations.iter().map(|d| serde_json::to_value(d).unwrap_or(J::Null)).collect())
    }
}

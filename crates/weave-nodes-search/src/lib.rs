// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-nodes-search`: Weave's Document Search node as a native kernel.
//!
//! Splits documents into overlapping passages, keeps a persistent tantivy
//! index under `<home>/.weave/search-index/` (incremental by file size and
//! modification time, capped at 512 MiB LRU), and indexes wire-supplied
//! `documents` in memory only. On `wasm32`, returns a clear error.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use weave_core::declaration::Declaration;
use weave_core::kernels::{Catalog, Entry};
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::ValueMap;

#[cfg(not(target_arch = "wasm32"))]
pub mod chunker;
#[cfg(not(target_arch = "wasm32"))]
pub mod index_store;
#[cfg(not(target_arch = "wasm32"))]
pub mod query;
#[cfg(not(target_arch = "wasm32"))]
pub mod search;
#[cfg(not(target_arch = "wasm32"))]
pub mod tokenizer;

const DECLARATIONS: &[&str] = &[include_str!("../declarations/document_search.json")];

fn table() -> &'static HashMap<String, Arc<Declaration>> {
    static TABLE: OnceLock<HashMap<String, Arc<Declaration>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut out = HashMap::new();
        for text in DECLARATIONS {
            let list: Vec<Declaration> =
                serde_json::from_str(text).expect("an embedded declaration file parses");
            for mut d in list {
                d.language = "rust".into();
                d.provider = "native".into();
                d.native_kernel = Some(d.kind.clone());
                out.insert(d.kind.clone(), Arc::new(d));
            }
        }
        out
    })
}

/// The declaration of class *kind*. Panics on a kind this crate does not carry.
pub fn declaration(kind: &str) -> Arc<Declaration> {
    table().get(kind).cloned().unwrap_or_else(|| panic!("weave-nodes-search has no declaration of {kind}"))
}

/// Every class this crate carries, sorted.
pub fn kinds() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = entries().iter().map(|e| e.kind).collect();
    out.sort_unstable();
    out
}

fn make<K: Kernel + Default + 'static>() -> Box<dyn Kernel> {
    Box::<K>::default()
}

pub(crate) fn entry<K: Kernel + Default + 'static>(kind: &'static str) -> Entry {
    let mut e = Entry::new(kind, (*declaration(kind)).clone(), make::<K>);
    for p in e.spec.inputs.iter_mut().chain(e.spec.outputs.iter_mut()) {
        p.datatype = weave_stdlib::canonical_type(&p.datatype);
    }
    e
}

/// Every native kernel of the Search suite.
pub fn entries() -> Vec<Entry> {
    vec![entry::<DocumentSearch>("DocumentSearch")]
}

/// Adds the Search suite's kernels to *catalog*.
pub fn register(catalog: &mut Catalog) {
    for e in entries() {
        catalog.add(e);
    }
}

struct SearchHooks {
    rebuild: Arc<AtomicBool>,
}

impl Hooks for SearchHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        match name {
            "search_btn" => ui.execute(),
            "rebuild_btn" => {
                self.rebuild.store(true, Ordering::SeqCst);
                ui.execute();
            }
            _ => {}
        }
        Ok(())
    }
}

/// `DocumentSearch` kernel: ranked passage search with a saved tantivy index.
#[derive(Default)]
pub struct DocumentSearch {
    rebuild: Arc<AtomicBool>,
}

impl Kernel for DocumentSearch {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let force_rebuild = self.rebuild.swap(false, Ordering::SeqCst);
        #[cfg(not(target_arch = "wasm32"))]
        {
            search::compute(inputs, ctx, force_rebuild)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (inputs, ctx, force_rebuild);
            Err(KernelError::new("Document Search is not available on wasm32."))
        }
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SearchHooks { rebuild: self.rebuild.clone() }))
    }
}

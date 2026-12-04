// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Native kernels and the catalog that finds them.
//!
//! A catalog entry is a kind (`"weave.math.arithmetic"`), the class name
//! graph files save (`"PythonArithmeticNode"`, so a file written by the
//! Python engine loads here), a [`NodeSpec`] and a constructor.  A
//! `NodeDef` opts into a native kernel with `rust_kernel = "<kind>"`; the
//! Python bindings then run this kernel with the definition's ports and
//! controls, and fall back to the Python `compute` where none exists.

pub mod core;
pub mod math;

use std::collections::HashMap;

use crate::declaration::Declaration;
use crate::node::{Kernel, NodeSpec};

pub type Make = fn() -> Box<dyn Kernel>;

#[derive(Clone)]
pub struct Entry {
    pub kind: &'static str,
    pub spec: NodeSpec,
    pub declaration: Declaration,
    pub make: Make,
}

impl Entry {
    /// Construct an entry from its full [`Declaration`], deriving `spec`
    /// via [`Declaration::to_spec`] and populating `state` if unset.
    pub fn new(kind: &'static str, mut declaration: Declaration, make: Make) -> Self {
        if declaration.state.api < 1 {
            declaration.state.api = 1;
        }
        if declaration.state.signature.is_empty() {
            declaration.state.signature = declaration.signature();
        }
        let spec = declaration.to_spec();
        Entry { kind, spec, declaration, make }
    }
}

#[derive(Clone, Default)]
pub struct Catalog {
    by_kind: HashMap<String, Entry>,
    kind_of_class: HashMap<String, String>,
}

impl Catalog {
    /// The kernels that ship with the core.
    pub fn builtin() -> Self {
        let mut c = Catalog::default();
        for entry in core::entries().into_iter().chain(math::entries()) {
            c.add(entry);
        }
        c
    }

    pub fn add(&mut self, entry: Entry) {
        let kind = entry.kind.to_string();
        // A kind that replaces old classes answers to their names too, so a
        // graph saved by a version that used one loads as it (§15.1). A
        // kind's own `class_name` always wins; of two kinds that supersede
        // the same class, the first added keeps it.
        for class in &entry.declaration.meta.supersedes {
            if !class.is_empty() {
                self.kind_of_class.entry(class.clone()).or_insert_with(|| kind.clone());
            }
        }
        self.kind_of_class.insert(entry.spec.class_name.clone(), kind.clone());
        self.by_kind.insert(kind, entry);
    }

    pub fn get(&self, kind: &str) -> Option<&Entry> {
        self.by_kind.get(kind)
    }

    /// The entry a saved class name refers to.
    pub fn for_class(&self, class_name: &str) -> Option<&Entry> {
        self.kind_of_class.get(class_name).and_then(|k| self.by_kind.get(k))
    }

    pub fn kinds(&self) -> Vec<&str> {
        let mut kinds: Vec<&str> = self.by_kind.keys().map(String::as_str).collect();
        kinds.sort_unstable();
        kinds
    }
}

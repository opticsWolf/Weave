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

use crate::declaration::{ControlDecl, Declaration, FORMAT, Meta, PortDecl};
use crate::node::{Kernel, NodeSpec};

pub type Make = fn() -> Box<dyn Kernel>;

/// The declaration of a native kernel: *kind_name* is the class a `.weave`
/// file saves and *catalog_kind* the [`Entry`] kind that builds it, which is
/// also its `module` and its `native_kernel`. A suite's `entries()` writes
/// nothing else about a node's provenance, so this is where `rust`/`native`
/// is decided -- once, rather than in every suite module.
pub(crate) fn native_decl(
    kind_name: &str,
    catalog_kind: &str,
    meta: Meta,
    inputs: Vec<PortDecl>,
    outputs: Vec<PortDecl>,
    controls: Vec<ControlDecl>,
) -> Declaration {
    Declaration {
        format: FORMAT.into(),
        kind: kind_name.into(),
        module: catalog_kind.into(),
        language: "rust".into(),
        provider: "native".into(),
        source: "native".into(),
        meta,
        execution: "native".into(),
        inputs,
        outputs,
        controls,
        native_kernel: Some(catalog_kind.into()),
        ..Default::default()
    }
}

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
    /// The retired class names this catalog refuses to build (a legacy V6
    /// class a suite does not migrate), by class name: why, said in the
    /// load's error.
    rejected_classes: HashMap<String, String>,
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
        // the same class, the first added keeps it. A refused class is
        // never aliased: a rejection outlives the kinds that would claim it.
        for class in &entry.declaration.meta.supersedes {
            if !class.is_empty() && !self.rejected_classes.contains_key(class) {
                self.kind_of_class.entry(class.clone()).or_insert_with(|| kind.clone());
            }
        }
        if !self.rejected_classes.contains_key(&entry.spec.class_name) {
            self.kind_of_class.insert(entry.spec.class_name.clone(), kind.clone());
        }
        self.by_kind.insert(kind, entry);
    }

    /// Refuse *class_name* from now on, saying *reason*: a session that
    /// holds it is refused as a whole rather than loading it as a ghost
    /// (its plugin supposedly missing) or as the kind it aliases. Classes
    /// the catalog does not know are not affected. Called as
    /// `Catalog::reject_class(&mut catalog, class, reason)` where
    /// [`NodeFactory`](crate::document::NodeFactory) is in scope, whose
    /// one-argument method of the same name wins the method call.
    pub fn reject_class(&mut self, class_name: impl Into<String>, reason: impl Into<String>) {
        let class_name = class_name.into();
        // A refused class cannot also be an alias: the kind it would load
        // as must not claim it.
        self.kind_of_class.remove(&class_name);
        self.rejected_classes.insert(class_name, reason.into());
    }

    /// Why *class_name* is refused, if it is.
    pub fn rejection(&self, class_name: &str) -> Option<&str> {
        self.rejected_classes.get(class_name).map(String::as_str)
    }

    /// The refused class names, sorted.
    pub fn rejected_classes(&self) -> Vec<&str> {
        let mut classes: Vec<&str> = self.rejected_classes.keys().map(String::as_str).collect();
        classes.sort_unstable();
        classes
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

/// The catalog as the document's [`NodeFactory`](crate::document::NodeFactory):
/// a saved class name (or a native kind) finds its entry here, and a
/// retired class is refused here. The document holds a `dyn NodeFactory`
/// and never a catalog, so the tie belongs to the side that knows the
/// kinds: the catalog.
impl crate::document::NodeFactory for Catalog {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        let e = self.for_class(class_name).or_else(|| self.get(class_name))?;
        Some((e.spec.clone(), (e.make)()))
    }

    fn reject_class(&self, class_name: &str) -> Option<String> {
        self.rejection(class_name).map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::document::{Factories, NodeFactory};
    use crate::node::{Context, FnKernel, KernelOutput};
    use crate::value::ValueMap;

    /// A kind of *class_name* that also replaces the classes in *supersedes*:
    /// one output, nothing to compute.
    fn entry(kind: &'static str, class_name: &str, supersedes: &[&str]) -> Entry {
        let spec = NodeSpec::new(class_name).output("out", "float");
        let mut declaration = Declaration::from_spec(kind, &spec);
        declaration.meta.supersedes = supersedes.iter().map(|c| c.to_string()).collect();
        let make: Make = || Box::new(FnKernel(|_: &ValueMap, _: &mut Context| Ok(KernelOutput::Nothing)));
        Entry::new(kind, declaration, make)
    }

    /// Register a refusal: the inherent method, named in full because a
    /// [`NodeFactory`] in scope would win the method call with its own
    /// one-argument `reject_class`.
    fn refuse(catalog: &mut Catalog, class_name: &str, reason: &str) {
        Catalog::reject_class(catalog, class_name, reason);
    }

    #[test]
    fn a_refused_class_is_never_aliased_by_the_kinds_that_supersede_it() {
        let mut catalog = Catalog::default();
        catalog.add(entry("weave.test.kept", "KeptNode", &["OldNode", "RetiredV6Node"]));
        assert_eq!(
            catalog.for_class("RetiredV6Node").map(|e| e.kind),
            Some("weave.test.kept"),
            "a superseded class loads as its kind"
        );

        refuse(&mut catalog, "RetiredV6Node", "retired in v7: no kind replaces it");
        assert_eq!(catalog.rejection("RetiredV6Node"), Some("retired in v7: no kind replaces it"));
        assert!(catalog.for_class("RetiredV6Node").is_none(), "a refused class stops being an alias");
        assert!(catalog.for_class("OldNode").is_some(), "its neighbours are untouched");
        assert_eq!(catalog.rejection("OldNode"), None);
        assert_eq!(catalog.rejected_classes(), vec!["RetiredV6Node"]);

        // Neither `supersedes` nor a kind of that very class name claims it
        // afterwards: the refusal is the last word.
        catalog.add(entry("weave.test.late", "LateNode", &["RetiredV6Node"]));
        catalog.add(entry("weave.test.same", "RetiredV6Node", &[]));
        assert!(catalog.for_class("RetiredV6Node").is_none());
        assert_eq!(catalog.rejection("RetiredV6Node"), Some("retired in v7: no kind replaces it"));
        assert_eq!(catalog.get("weave.test.same").map(|e| e.kind), Some("weave.test.same"));

        // The list is sorted, and a second reason replaces the first.
        refuse(&mut catalog, "AnotherNode", "retired too");
        assert_eq!(catalog.rejected_classes(), vec!["AnotherNode", "RetiredV6Node"]);
        refuse(&mut catalog, "AnotherNode", "still retired");
        assert_eq!(catalog.rejection("AnotherNode"), Some("still retired"));

        // The document asks every factory, and any refusal stands.
        let factories = Factories(vec![Arc::new(Catalog::default()), Arc::new(catalog)]);
        assert_eq!(
            factories.reject_class("RetiredV6Node"),
            Some("retired in v7: no kind replaces it".to_string())
        );
        assert_eq!(factories.reject_class("OldNode"), Option::<String>::None, "nothing refuses it");
    }
}

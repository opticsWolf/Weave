// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Topology: the node table, the ports of a node and the wires between them.
//!
//! `Engine` keeps its nodes as `Vec<Option<NodeData>>`: a removed node leaves a
//! tombstone and its `NodeId` is never handed out again, so `Flight`'s tokens
//! and `weave-silk`'s live wiring can never come to point at another node.
//! Tombstones are compacted only where ids are rebuilt anyway (a load).

use super::*;

use crate::types::EXEC;

impl Engine {
    // ── the node table ───────────────────────────────────────────

    pub fn add_node(&mut self, spec: &NodeSpec, kernel: Box<dyn Kernel>) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        let port_in = |p: &crate::node::PortSpec| InPort {
            name: p.name.clone(),
            datatype: p.datatype.clone(),
            ty: self.types.resolve(&p.datatype),
            source: None,
        };
        let inputs = spec.inputs.iter().map(port_in).collect();
        let outputs = spec
            .outputs
            .iter()
            .map(|p| OutPort {
                name: p.name.clone(),
                datatype: p.datatype.clone(),
                ty: self.types.resolve(&p.datatype),
                targets: Vec::new(),
            })
            .collect();
        let mut params = IndexMap::new();
        let mut displays = ValueMap::new();
        for p in &spec.params {
            if p.role == Role::Display {
                displays.insert(p.name.clone(), p.default.clone());
            }
            params.insert(
                p.name.clone(),
                Param {
                    role: p.role,
                    value: p.default.clone(),
                    default: p.default.clone(),
                    persist: p.persist,
                    enabled: p.enabled,
                    history: p.history,
                    recent: Vec::new(),
                },
            );
        }
        let hooks = kernel.hooks();
        self.nodes.push(Some(NodeData {
            uid: new_uid(),
            class_name: spec.class_name.clone(),
            title: spec.title.clone(),
            inputs,
            outputs,
            params,
            kernel: Some(kernel),
            hooks,
            activity: false,
            dirty: true,
            computing: false,
            rerun: false,
            detached: None,
            inputs_changed: false,
            run_gen: 0,
            busy: false,
            timing: Timing::default(),
            opaque: false,
            manual: spec.manual,
            state: NodeState::Normal,
            disabled_behavior: DisabledBehavior::UseNone,
            port_defaults: ValueMap::new(),
            cache: IndexMap::new(),
            last_valid: ValueMap::new(),
            last_error: None,
            displays,
            streams: Vec::new(),
            progress: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            structure_keys: spec.structure_keys.clone(),
            facts: spec.facts.clone(),
            gathered: ValueMap::new(),
            parked_wires: Vec::new(),
            parked_values: HashMap::new(),
        }));
        id
    }

    pub fn remove_node(&mut self, id: NodeId) -> Result<(), EngineError> {
        // The node is going: its detached run is stopped first, while the
        // kernel that holds the token is still here.
        let _ = self.cancel_detached(id);
        let inputs: Vec<String> = self.node(id)?.inputs.iter().map(|p| p.name.clone()).collect();
        for name in inputs {
            // The node is going: no reshape of it for a cut wire.
            self.disconnect_in(id, &name, false)?;
        }
        let targets: Vec<(NodeId, String)> =
            self.node(id)?.outputs.iter().flat_map(|p| p.targets.clone()).collect();
        for (dst, port) in targets {
            self.disconnect(dst, &port)?;
        }
        self.nodes[id.0 as usize] = None;
        Ok(())
    }

    pub fn node_ids(&self) -> Vec<NodeId> {
        (0..self.nodes.len() as u32).map(NodeId).filter(|id| self.nodes[id.0 as usize].is_some()).collect()
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.nodes.get(id.0 as usize).is_some_and(|n| n.is_some())
    }

    pub(super) fn node(&self, id: NodeId) -> Result<&NodeData, EngineError> {
        self.nodes.get(id.0 as usize).and_then(|n| n.as_ref()).ok_or(EngineError::NoNode(id))
    }

    pub(super) fn node_mut(&mut self, id: NodeId) -> Result<&mut NodeData, EngineError> {
        self.nodes.get_mut(id.0 as usize).and_then(|n| n.as_mut()).ok_or(EngineError::NoNode(id))
    }

    pub(super) fn n(&self, id: NodeId) -> &NodeData {
        self.nodes[id.0 as usize].as_ref().expect("live node")
    }

    pub(super) fn n_mut(&mut self, id: NodeId) -> &mut NodeData {
        self.nodes[id.0 as usize].as_mut().expect("live node")
    }

    /// The node with this uid, if any.
    pub fn find_uid(&self, uid: &str) -> Option<NodeId> {
        self.nodes.iter().enumerate().find_map(|(i, n)| match n {
            Some(n) if n.uid == uid => Some(NodeId(i as u32)),
            _ => None,
        })
    }

    // ── ports ────────────────────────────────────────────────────

    /// `(name, datatype)` of the inputs.
    pub fn inputs(&self, id: NodeId) -> Result<Vec<(String, String)>, EngineError> {
        Ok(self.node(id)?.inputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect())
    }

    pub fn outputs(&self, id: NodeId) -> Result<Vec<(String, String)>, EngineError> {
        Ok(self.node(id)?.outputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect())
    }

    /// The inputs `output` of `id` feeds, in wire order.
    pub fn targets_of(&self, id: NodeId, output: &str) -> Result<Vec<(NodeId, String)>, EngineError> {
        let node = self.node(id)?;
        Ok(node.outputs.iter().find(|p| p.name == output).map(|p| p.targets.clone()).unwrap_or_default())
    }

    /// Add one port at the end (an edit, R5d-5). The node's other ports
    /// and their wires stay.
    pub fn add_port(
        &mut self,
        id: NodeId,
        name: &str,
        datatype: &str,
        output: bool,
    ) -> Result<(), EngineError> {
        let (mut inputs, mut outputs) = (self.inputs(id)?, self.outputs(id)?);
        let side = if output { &mut outputs } else { &mut inputs };
        if side.iter().any(|(n, _)| n == name) {
            return Err(EngineError::NoPort {
                node: id,
                port: format!("{name} (already there)"),
                kind: "new",
            });
        }
        side.push((name.to_string(), datatype.to_string()));
        self.set_ports(id, inputs, outputs)?;
        self.emit(Event::Ports(id));
        Ok(())
    }

    /// Remove one port and cut its wires (an edit, R5d-5).
    pub fn remove_port(&mut self, id: NodeId, name: &str, output: bool) -> Result<(), EngineError> {
        let (mut inputs, mut outputs) = (self.inputs(id)?, self.outputs(id)?);
        let side = if output { &mut outputs } else { &mut inputs };
        let before = side.len();
        side.retain(|(n, _)| n != name);
        if side.len() == before {
            return Err(EngineError::NoPort {
                node: id,
                port: name.into(),
                kind: if output { "output" } else { "input" },
            });
        }
        self.set_ports(id, inputs, outputs)?;
        self.emit(Event::Ports(id));
        Ok(())
    }

    /// Replace a node's ports (dynamic ports), keeping the wires of the
    /// names that remain. Wires of removed ports are cut on both ends.
    pub fn set_ports(
        &mut self,
        id: NodeId,
        inputs: Vec<(String, String)>,
        outputs: Vec<(String, String)>,
    ) -> Result<(), EngineError> {
        self.node(id)?;
        let keep_in: HashSet<&str> = inputs.iter().map(|(n, _)| n.as_str()).collect();
        let keep_out: HashSet<&str> = outputs.iter().map(|(n, _)| n.as_str()).collect();
        // Inputs going away: forget them at their source.
        let gone_in: Vec<(NodeId, String, String)> = self
            .n(id)
            .inputs
            .iter()
            .filter(|p| !keep_in.contains(p.name.as_str()))
            .filter_map(|p| p.source.clone().map(|(src, out)| (src, out, p.name.clone())))
            .collect();
        for (src, out, name) in gone_in {
            if let Some(Some(s)) = self.nodes.get_mut(src.0 as usize) {
                if let Some(port) = s.outputs.iter_mut().find(|p| p.name == out) {
                    port.targets.retain(|(d, i)| !(*d == id && *i == name));
                }
            }
        }
        // Outputs going away: their targets lose their source.
        let gone_out: Vec<(NodeId, String)> = self
            .n(id)
            .outputs
            .iter()
            .filter(|p| !keep_out.contains(p.name.as_str()))
            .flat_map(|p| p.targets.clone())
            .collect();
        for (dst, input) in gone_out {
            if let Some(Some(d)) = self.nodes.get_mut(dst.0 as usize) {
                if let Some(port) = d.inputs.iter_mut().find(|p| p.name == input) {
                    port.source = None;
                }
            }
        }
        let old_in: HashMap<String, Option<Wire>> =
            self.n(id).inputs.iter().map(|p| (p.name.clone(), p.source.clone())).collect();
        let old_out: HashMap<String, Vec<(NodeId, String)>> =
            self.n(id).outputs.iter().map(|p| (p.name.clone(), p.targets.clone())).collect();
        let new_in: Vec<InPort> = inputs
            .into_iter()
            .map(|(name, datatype)| InPort {
                ty: self.types.resolve(&datatype),
                source: old_in.get(&name).cloned().flatten(),
                name,
                datatype,
            })
            .collect();
        let new_out: Vec<OutPort> = outputs
            .into_iter()
            .map(|(name, datatype)| OutPort {
                ty: self.types.resolve(&datatype),
                targets: old_out.get(&name).cloned().unwrap_or_default(),
                name,
                datatype,
            })
            .collect();
        let node = self.n_mut(id);
        node.inputs = new_in;
        node.outputs = new_out;
        Ok(())
    }

    // ── wires ────────────────────────────────────────────────────

    /// Wire `src.output` to `dst.input`, replacing what fed that input
    /// (single source).  With `check_types`, an incompatible pair is
    /// refused (the canvas rule); the headless Python engine does not
    /// check.
    pub fn connect(
        &mut self,
        src: NodeId,
        output: &str,
        dst: NodeId,
        input: &str,
        check_types: bool,
    ) -> Result<(), EngineError> {
        let src_ty = self
            .node(src)?
            .outputs
            .iter()
            .find(|p| p.name == output)
            .map(|p| p.ty)
            .ok_or_else(|| EngineError::NoPort { node: src, port: output.into(), kind: "output" })?;
        let dst_ty = self
            .node(dst)?
            .inputs
            .iter()
            .find(|p| p.name == input)
            .map(|p| p.ty)
            .ok_or_else(|| EngineError::NoPort { node: dst, port: input.into(), kind: "input" })?;
        if check_types && !self.types.can_connect(src_ty, dst_ty) {
            return Err(EngineError::TypeMismatch {
                source_type: self.types.name(src_ty).into(),
                target_type: self.types.name(dst_ty).into(),
            });
        }
        self.unlink(dst, input);
        let port = self.n_mut(dst).inputs.iter_mut().find(|p| p.name == input).expect("checked");
        port.source = Some((src, output.to_string()));
        let out = self.n_mut(src).outputs.iter_mut().find(|p| p.name == output).expect("checked");
        out.targets.push((dst, input.to_string()));
        self.emit(Event::Wire(dst, input.to_string()));
        if !self.host_driven {
            // (A host-driven engine's host propagates dirtiness itself.)
            self.set_dirty(dst);
            // set_dirty stops at a dirty node; new wiring must still reach
            // everything downstream of the target.
            self.mark_downstream_dirty(dst);
        }
        Ok(())
    }

    /// Remove the wire feeding `dst.input`, if any. Unplugging a dynamic
    /// node's structure key hands its shape back to the control of that
    /// name at once (`on_port_connection_changed`).
    pub fn disconnect(&mut self, dst: NodeId, input: &str) -> Result<(), EngineError> {
        self.disconnect_in(dst, input, true)
    }

    fn disconnect_in(&mut self, dst: NodeId, input: &str, reshape: bool) -> Result<(), EngineError> {
        self.node(dst)?.inputs.iter().find(|p| p.name == input).ok_or_else(|| EngineError::NoPort {
            node: dst,
            port: input.into(),
            kind: "input",
        })?;
        if self.unlink(dst, input) {
            self.emit(Event::Wire(dst, input.to_string()));
            if !self.host_driven {
                self.set_dirty(dst);
            }
            if reshape && self.n(dst).structure_keys.iter().any(|k| k == input) {
                self.n_mut(dst).gathered.shift_remove(input);
                // A shape that cannot be built keeps the one the node has.
                let _ = self.reshape(dst);
            }
        }
        Ok(())
    }

    pub(super) fn unlink(&mut self, dst: NodeId, input: &str) -> bool {
        let source =
            self.n_mut(dst).inputs.iter_mut().find(|p| p.name == input).and_then(|p| p.source.take());
        match source {
            Some((src, output)) => {
                if let Some(Some(node)) = self.nodes.get_mut(src.0 as usize) {
                    if let Some(out) = node.outputs.iter_mut().find(|p| p.name == output) {
                        out.targets.retain(|(n, p)| !(*n == dst && p == input));
                    }
                }
                true
            }
            None => false,
        }
    }

    /// Where `dst.input` is fed from.
    pub fn source_of(&self, dst: NodeId, input: &str) -> Option<(NodeId, String)> {
        self.node(dst).ok()?.inputs.iter().find(|p| p.name == input)?.source.clone()
    }

    /// Every wire, as `(src, output, dst, input)`, in node and port order.
    pub fn connections(&self) -> Vec<(NodeId, String, NodeId, String)> {
        let mut out = Vec::new();
        for id in self.node_ids() {
            for port in &self.n(id).outputs {
                for (dst, input) in &port.targets {
                    out.push((id, port.name.clone(), *dst, input.clone()));
                }
            }
        }
        out
    }

    // ── graph walks ──────────────────────────────────────────────

    /// Distinct downstream nodes, in port and wiring order.
    pub fn successors(&self, id: NodeId) -> Vec<NodeId> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Ok(node) = self.node(id) {
            for port in &node.outputs {
                for (dst, _) in &port.targets {
                    if seen.insert(*dst) {
                        out.push(*dst);
                    }
                }
            }
        }
        out
    }

    /// Distinct upstream nodes, in input order, whatever the wire carries
    /// (an exec wire included: a pulse still comes from above).
    pub fn predecessors(&self, id: NodeId) -> Vec<NodeId> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Ok(node) = self.node(id) {
            for port in &node.inputs {
                if let Some((src, _)) = &port.source {
                    if seen.insert(*src) {
                        out.push(*src);
                    }
                }
            }
        }
        out
    }

    /// As [`Engine::successors`], through data outputs only: an exec
    /// wire carries a pulse, not a value, so dirtiness never crosses it
    /// (`DataFlowCore._iter_downstream_nodes`).
    pub(super) fn dirty_successors(&self, id: NodeId) -> Vec<NodeId> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Ok(node) = self.node(id) {
            for port in node.outputs.iter().filter(|p| p.ty != EXEC) {
                for (dst, _) in &port.targets {
                    if seen.insert(*dst) {
                        out.push(*dst);
                    }
                }
            }
        }
        out
    }

    /// What an edit of the nodes `uids` can set evaluating, as uids: the
    /// nodes themselves, everything downstream of them, and whatever those
    /// wait on -- an upstream node that is computing while a dirty node of
    /// the cascade needs its output. Unknown uids are ignored.
    pub fn cascade_of<'a>(&self, uids: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
        let wanted: HashSet<&str> = uids.into_iter().collect();
        let mut stack: Vec<NodeId> =
            self.node_ids().into_iter().filter(|id| wanted.contains(self.n(*id).uid.as_str())).collect();
        let mut down: HashSet<NodeId> = HashSet::new();
        while let Some(id) = stack.pop() {
            if down.insert(id) {
                stack.extend(self.successors(id));
            }
        }
        let mut scope: HashSet<NodeId> = down.clone();
        let mut pending: Vec<NodeId> = down.iter().copied().filter(|id| self.n(*id).dirty).collect();
        let mut seen: HashSet<NodeId> = HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            for port in &self.n(id).inputs {
                let Some((src, _)) = &port.source else { continue };
                let n = self.n(*src);
                if n.computing {
                    scope.insert(*src);
                } else if n.dirty {
                    pending.push(*src);
                }
            }
        }
        scope.into_iter().map(|id| self.n(id).uid.clone()).collect()
    }

    /// Evaluations in flight that an edit of `uids` waits for: tokens of
    /// nodes in [`Engine::cascade_of`] and every token not tied to a node.
    /// An unrelated long compute elsewhere in the graph is not counted.
    pub fn fence_count_for<'a>(&self, uids: impl IntoIterator<Item = &'a str>) -> usize {
        let scope = self.cascade_of(uids);
        self.fence.count_where(|node| node.is_none_or(|u| scope.contains(u)))
    }
}

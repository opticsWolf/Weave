// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Dynamic shape (R6): a node whose ports and controls follow its inputs.
//!
//! A dynamic node declares `structure_keys`; the values those keys hold pick
//! the facts (`Hooks::facts`), the facts pick the shape (`Hooks::shape`), and
//! [`Engine::apply_shape`] makes the node match it -- keeping what survives by
//! name, and parking the wires and control values that go, so a later shape
//! that brings the name back brings them back with it.

use super::*;

use crate::node::{ParamSpec, PortSpec, Shape};

impl Engine {
    // ── facts and parked wires (R6) ──────────────────────────────

    /// The inputs and parameters that decide the node's shape (empty for
    /// a static node).
    pub fn structure_keys(&self, id: NodeId) -> Result<&[String], EngineError> {
        Ok(&self.node(id)?.structure_keys)
    }

    /// Whether the node changes shape with its structure keys.
    pub fn is_dynamic(&self, id: NodeId) -> Result<bool, EngineError> {
        let node = self.node(id)?;
        Ok(!node.structure_keys.is_empty() && node.hooks.is_some())
    }

    /// The facts the node's current shape was built for (`None`: static).
    pub fn facts(&self, id: NodeId) -> Result<&Value, EngineError> {
        Ok(&self.node(id)?.facts)
    }

    /// Record the facts a host built the node's shape for itself (a canvas
    /// node that reshapes its own widgets), so the document saves them.
    pub fn set_facts_quiet(&mut self, id: NodeId, facts: Value) -> Result<(), EngineError> {
        self.node_mut(id)?.facts = facts;
        Ok(())
    }

    /// Wires a shape change took away and keeps for a shape that brings
    /// their port back.
    pub fn parked_wires(&self, id: NodeId) -> Result<&[ParkedWire], EngineError> {
        Ok(&self.node(id)?.parked_wires)
    }

    /// What each structure key is now, as `StructureTracker.effective_values`
    /// works it out: a control whose input is unconnected (or that has no
    /// input) gives its value; a connected input gives its last gathered
    /// upstream value, or its control's value until one has been seen. An
    /// input with no control and no gathered value makes the answer
    /// unknown (`None`): a node keeps its shape until real data arrives.
    fn effective_values(&self, id: NodeId) -> Option<ValueMap> {
        let node = self.n(id);
        let mut values = ValueMap::new();
        for key in &node.structure_keys {
            let control = node.params.get(key).filter(|p| !matches!(p.role, Role::Output | Role::Action));
            let connected = node.inputs.iter().any(|p| &p.name == key && p.source.is_some());
            let value = match (control, connected) {
                (Some(p), false) => p.value.clone(),
                _ => match (node.gathered.get(key), control) {
                    (Some(v), _) => v.clone(),
                    (None, Some(p)) => p.value.clone(),
                    (None, None) => return None,
                },
            };
            values.insert(key.clone(), value);
        }
        Some(values)
    }

    // ── reshaping ────────────────────────────────────────────────

    /// Re-derive a dynamic node's facts from its structure keys and, if
    /// they moved, make the node match the shape they call for. Returns
    /// whether it changed shape. A static node, or one whose keys are not
    /// known yet, does not change. An error from the node's hooks leaves
    /// it as it was (`EngineError::Hook`).
    pub fn reshape(&mut self, id: NodeId) -> Result<bool, EngineError> {
        let node = self.node(id)?;
        let Some(hooks) = node.hooks.clone().filter(|_| !node.structure_keys.is_empty()) else {
            return Ok(false);
        };
        let Some(values) = self.effective_values(id) else { return Ok(false) };
        let hook_error = |name: &str, error| EngineError::Hook { node: id, name: name.into(), error };
        let facts = hooks.facts(&values).map_err(|e| hook_error("facts()", e))?;
        if facts == self.n(id).facts {
            return Ok(false);
        }
        let shape = hooks.shape(&facts).map_err(|e| hook_error("structure()", e))?;
        self.apply_shape(id, shape, true);
        self.n_mut(id).facts = facts;
        Ok(true)
    }

    /// Give a dynamic node the shape of saved `facts` outright, with no
    /// comparison and nothing parked (a load, an undone delete). Values
    /// set afterwards land in the controls this makes. A node whose host
    /// builds its shape itself (a canvas view) only keeps the facts.
    pub fn restore_shape(&mut self, id: NodeId, facts: Value) -> Result<(), EngineError> {
        let node = self.node(id)?;
        let Some(hooks) = node.hooks.clone().filter(|_| !node.structure_keys.is_empty()) else {
            self.n_mut(id).facts = facts;
            return Ok(());
        };
        let shape = hooks.shape(&facts).map_err(|error| EngineError::Hook {
            node: id,
            name: "structure()".into(),
            error,
        })?;
        self.apply_shape(id, shape, false);
        self.n_mut(id).facts = facts;
        Ok(())
    }

    /// Make the node match `shape`, keeping what survives by name: a kept
    /// port keeps its wires (a retyped one those its new type can carry), a
    /// kept parameter its value and flag. With `park`, what goes is kept
    /// aside -- a removed port's wires, a removed control's saved value, a
    /// wire a retype cannot carry -- and comes back when a later shape
    /// brings the name back and the other end is still free. That is the
    /// canvas host's rule (`_apply_layout`); a restore parks nothing.
    fn apply_shape(&mut self, id: NodeId, shape: Shape, park: bool) {
        let new_in = self.resolve_ports(&shape.inputs);
        let new_out = self.resolve_ports(&shape.outputs);

        // 1. The wires that go: with a port that goes, or across a retype
        //    that cannot carry them.
        let mut parked: Vec<ParkedWire> = Vec::new();
        let mut retype_cut: Vec<(NodeId, String)> = Vec::new(); // (dst, input) to unlink
        self.park_input_wires(id, &new_in, &mut parked, &mut retype_cut);
        self.park_output_wires(id, &new_out, &mut parked, &mut retype_cut);
        // Inputs of other nodes that lose their source.
        let mut orphaned: Vec<(NodeId, String)> =
            parked.iter().filter(|w| w.output).map(|w| (w.peer, w.peer_port.clone())).collect();
        orphaned.dedup();
        for (dst, input) in &retype_cut {
            self.unlink(*dst, input);
        }

        // 2. Ports: kept by name, retyped in place, removed with their wires.
        let ports =
            |list: &[PortSpec]| list.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect::<Vec<_>>();
        self.set_ports(id, ports(&shape.inputs), ports(&shape.outputs)).expect("live node");

        // 3. Parameters, in the shape's order.
        let node = self.n_mut(id);
        reshape_params(node, shape.params, park);
        // 4. Values of outputs that went.
        node.cache.retain(|k, _| new_out.contains_key(k));
        node.last_valid.retain(|k, _| new_out.contains_key(k));
        node.port_defaults.retain(|k, _| new_out.contains_key(k));
        node.gathered.retain(|k, _| new_in.contains_key(k) || node.params.contains_key(k));
        if park {
            node.parked_wires.extend(parked);
        }

        let cut: Vec<(NodeId, String)> =
            orphaned.into_iter().chain(retype_cut.into_iter().filter(|(d, _)| *d != id)).collect();
        self.announce_cut(&cut);
        self.emit(Event::Ports(id));
        self.emit(Event::Shape(id));
        self.hand_back_structure_keys(cut);

        // 5. Parked wires whose port is back.
        self.unpark_wires(id);
    }

    /// Each declared port's name and resolved type.
    fn resolve_ports(&self, ports: &[PortSpec]) -> HashMap<String, TypeId> {
        ports.iter().map(|p| (p.name.clone(), self.types.resolve(&p.datatype))).collect()
    }

    /// The wires into the node's inputs that the new inputs *new_in* do not
    /// keep: parked, and a retype's also listed to cut.
    fn park_input_wires(
        &self,
        id: NodeId,
        new_in: &HashMap<String, TypeId>,
        parked: &mut Vec<ParkedWire>,
        retype_cut: &mut Vec<(NodeId, String)>,
    ) {
        for p in &self.n(id).inputs {
            let Some((src, out)) = &p.source else { continue };
            let carries = |ty| self.port_type(*src, out, true).is_none_or(|s| self.types.can_connect(s, ty));
            let Some(cut) = wire_fate(p.ty, new_in.get(&p.name).copied(), carries) else { continue };
            parked.push(ParkedWire {
                output: false,
                port: p.name.clone(),
                peer: *src,
                peer_port: out.clone(),
            });
            if cut {
                retype_cut.push((id, p.name.clone()));
            }
        }
    }

    /// The wires out of the node's outputs that the new outputs *new_out* do
    /// not keep: parked, and a retype's also listed to cut.
    fn park_output_wires(
        &self,
        id: NodeId,
        new_out: &HashMap<String, TypeId>,
        parked: &mut Vec<ParkedWire>,
        retype_cut: &mut Vec<(NodeId, String)>,
    ) {
        for p in &self.n(id).outputs {
            let new_ty = new_out.get(&p.name).copied();
            for (dst, input) in &p.targets {
                let carries =
                    |ty| self.port_type(*dst, input, false).is_none_or(|d| self.types.can_connect(ty, d));
                let Some(cut) = wire_fate(p.ty, new_ty, carries) else { continue };
                parked.push(ParkedWire {
                    output: true,
                    port: p.name.clone(),
                    peer: *dst,
                    peer_port: input.clone(),
                });
                if cut {
                    retype_cut.push((*dst, input.clone()));
                }
            }
        }
    }

    /// Tell the inputs a reshape cut off (other nodes' and the node's own):
    /// a wire event each, and dirty unless the host drives them.
    fn announce_cut(&mut self, cut: &[(NodeId, String)]) {
        for (dst, input) in cut {
            if !self.contains(*dst) {
                continue;
            }
            self.emit(Event::Wire(*dst, input.clone()));
            if !self.host_driven {
                self.set_dirty(*dst);
            }
        }
    }

    /// A cut wire that fed another dynamic node's structure key hands its
    /// shape back to its control, as unplugging it would.
    fn hand_back_structure_keys(&mut self, cut: Vec<(NodeId, String)>) {
        for (dst, input) in cut {
            if self.contains(dst) && self.n(dst).structure_keys.contains(&input) {
                self.n_mut(dst).gathered.shift_remove(&input);
                let _ = self.reshape(dst);
            }
        }
    }

    fn port_type(&self, id: NodeId, port: &str, output: bool) -> Option<TypeId> {
        let node = self.node(id).ok()?;
        if output {
            node.outputs.iter().find(|p| p.name == port).map(|p| p.ty)
        } else {
            node.inputs.iter().find(|p| p.name == port).map(|p| p.ty)
        }
    }

    /// Reconnect the parked wires whose port the node has again, where the
    /// other end still exists, its input (or the node's) is free, and the
    /// types fit. A wire whose types do not fit yet stays parked (a later
    /// retype may fit); one whose other end is gone or rewired is dropped.
    fn unpark_wires(&mut self, id: NodeId) {
        let parked = std::mem::take(&mut self.n_mut(id).parked_wires);
        let mut keep = Vec::new();
        for wire in parked {
            let here = self.port_type(id, &wire.port, wire.output);
            let there = self.port_type(wire.peer, &wire.peer_port, !wire.output);
            let (Some(here), Some(there)) = (here, there) else {
                if here.is_none() && there.is_some() {
                    keep.push(wire); // the port is still away
                }
                continue;
            };
            let (src, out, dst, input, src_ty, dst_ty) = if wire.output {
                (id, wire.port.clone(), wire.peer, wire.peer_port.clone(), here, there)
            } else {
                (wire.peer, wire.peer_port.clone(), id, wire.port.clone(), there, here)
            };
            if self.source_of(dst, &input).is_some() {
                continue; // rewired meanwhile: leave it
            }
            if !self.types.can_connect(src_ty, dst_ty) {
                keep.push(wire);
                continue;
            }
            let _ = self.connect(src, &out, dst, &input, false);
        }
        if self.contains(id) {
            let node = self.n_mut(id);
            keep.append(&mut node.parked_wires);
            node.parked_wires = keep;
        }
    }

    // ── rebinding to a new spec (P2) ─────────────────────────────

    /// Bind node *id* to *spec* and *kernel* in place (P2, reconcile: a
    /// placeholder whose plugin has loaded). The node keeps its id, uid,
    /// title, state and every wire into or out of a port the spec keeps;
    /// its ports and parameters become the spec's, kept ones keeping their
    /// values (as a reshape keeps them). A caller that must not lose a
    /// wire passes a spec that includes the node's present ports. Refused
    /// while a job holds the node's kernel.
    pub fn rebind(
        &mut self,
        id: NodeId,
        spec: &NodeSpec,
        kernel: Box<dyn Kernel>,
    ) -> Result<(), EngineError> {
        if self.node(id)?.computing {
            return Err(EngineError::NoNode(id));
        }
        let shape =
            Shape { inputs: spec.inputs.clone(), outputs: spec.outputs.clone(), params: spec.params.clone() };
        self.apply_shape(id, shape, false);
        let hooks = kernel.hooks();
        let node = self.n_mut(id);
        node.class_name = spec.class_name.clone();
        node.kernel = Some(kernel);
        node.hooks = hooks;
        node.opaque = false;
        node.manual = spec.manual;
        node.structure_keys = spec.structure_keys.clone();
        node.facts = spec.facts.clone();
        node.last_error = None;
        self.emit(Event::Rebound(id));
        self.set_dirty(id);
        Ok(())
    }
}

/// What a reshape does to a wire on a port of type *old* that the new shape
/// types *new* (`None`: the port goes): `None`, it stays; `Some(false)`, it
/// is parked with its port; `Some(true)`, the retype cannot carry it
/// (*carries* says so for the new type) -- parked and cut.
fn wire_fate(old: TypeId, new: Option<TypeId>, carries: impl FnOnce(TypeId) -> bool) -> Option<bool> {
    match new {
        None => Some(false),
        Some(ty) if ty != old => (!carries(ty)).then_some(true),
        Some(_) => None,
    }
}

/// The node's parameters, in the shape's order: a kept one keeps its value
/// and flag and takes the new declaration; a new one starts from its parked
/// value, if any, else its default. What goes is parked (with *park*) and
/// its display dropped.
fn reshape_params(node: &mut NodeData, specs: Vec<ParamSpec>, park: bool) {
    let mut old = std::mem::take(&mut node.params);
    let mut params = IndexMap::new();
    for spec in specs {
        let name = spec.name.clone();
        let param = match old.shift_remove(&spec.name) {
            Some(p) => kept_param(spec, p),
            None => new_param(node, spec),
        };
        params.insert(name, param);
    }
    let mut displays_gone: Vec<String> = Vec::new();
    for (name, p) in old {
        if park && p.persist {
            node.parked_values.insert(name.clone(), p.value);
        }
        if p.role == Role::Display {
            displays_gone.push(name);
        }
    }
    for name in &displays_gone {
        node.displays.shift_remove(name);
    }
    node.params = params;
}

/// A parameter the new shape keeps: its value, flag and recent paths, under
/// the new declaration.
fn kept_param(spec: ParamSpec, p: Param) -> Param {
    Param {
        role: spec.role,
        value: p.value,
        default: spec.default,
        persist: spec.persist,
        enabled: p.enabled,
        history: spec.history,
        recent: p.recent.into_iter().take(spec.history).collect(),
    }
}

/// A parameter the new shape brings: its parked value, else its default.
fn new_param(node: &mut NodeData, spec: ParamSpec) -> Param {
    let value = node.parked_values.remove(&spec.name).unwrap_or_else(|| spec.default.clone());
    if spec.role == Role::Display {
        node.displays.insert(spec.name.clone(), value.clone());
    }
    Param {
        role: spec.role,
        value,
        default: spec.default,
        persist: spec.persist,
        enabled: spec.enabled,
        history: spec.history,
        recent: Vec::new(),
    }
}

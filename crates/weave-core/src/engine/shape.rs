// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Dynamic shape (R6): a node whose ports and controls follow its inputs, and
//! the edits that can set one off.
//!
//! A dynamic node declares `structure_keys`; the values those keys hold pick
//! the facts (`Hooks::facts`), the facts pick the shape (`Hooks::shape`), and
//! [`ShapeSession::apply_shape`] makes the node match it -- keeping what
//! survives by name, and parking the wires and control values that go, so a
//! later shape that brings the name back brings them back with it.
//!
//! A [`ShapeSession`] borrows the engine's topology, type registry and
//! [`Effects`] for the length of one edit: a wire made or cut, a parameter set,
//! ports replaced, a node removed or rebound -- each of which may reshape a
//! node, whose reshape may cut and remake wires, which may reshape another.

use super::*;

use super::effects::Effects;
use super::eval::Evaluator;

use crate::node::{ParamSpec, PortSpec, Shape};

/// One edit of the graph's shape, over borrowed engine parts.
pub(super) struct ShapeSession<'a> {
    topo: &'a mut Topology,
    types: &'a TypeRegistry,
    fx: &'a mut Effects,
}

impl<'a> ShapeSession<'a> {
    pub(super) fn new(topo: &'a mut Topology, types: &'a TypeRegistry, fx: &'a mut Effects) -> Self {
        ShapeSession { topo, types, fx }
    }

    // ── edits ────────────────────────────────────────────────────

    /// Wire `src.output` to `dst.input` (see [`Topology::link`]), say so and
    /// dirty the target's downstream (unless the engine is host-driven).
    pub(super) fn connect(
        &mut self,
        src: NodeId,
        output: &str,
        dst: NodeId,
        input: &str,
        check_types: bool,
    ) -> Result<(), EngineError> {
        self.topo.link(self.types, src, output, dst, input, check_types)?;
        self.fx.wired(self.topo, dst, input);
        Ok(())
    }

    /// Remove the wire feeding `dst.input`, if any. With `reshape`,
    /// unplugging a dynamic node's structure key hands its shape back to the
    /// control of that name at once (`on_port_connection_changed`).
    pub(super) fn disconnect(&mut self, dst: NodeId, input: &str, reshape: bool) -> Result<(), EngineError> {
        self.topo.has_input(dst, input)?;
        if self.topo.unlink(dst, input) {
            self.fx.cut(self.topo, dst, input);
            if reshape && self.topo.n(dst).structure_keys.iter().any(|k| k == input) {
                self.topo.n_mut(dst).gathered.shift_remove(input);
                // A shape that cannot be built keeps the one the node has.
                let _ = self.reshape(dst);
            }
        }
        Ok(())
    }

    /// Cut every wire of the node, stop its detached run, and drop it.
    pub(super) fn remove_node(&mut self, id: NodeId) -> Result<(), EngineError> {
        // The node is going: its detached run is stopped first, while the
        // kernel that holds the token is still here.
        let _ = Evaluator::cancel_detached(self.topo, id);
        let inputs: Vec<String> = self.topo.node(id)?.inputs.iter().map(|p| p.name.clone()).collect();
        for name in inputs {
            // The node is going: no reshape of it for a cut wire.
            self.disconnect(id, &name, false)?;
        }
        let targets: Vec<(NodeId, String)> =
            self.topo.node(id)?.outputs.iter().flat_map(|p| p.targets.clone()).collect();
        for (dst, port) in targets {
            self.disconnect(dst, &port, true)?;
        }
        self.topo.tombstone(id);
        Ok(())
    }

    /// Replace the node's ports as an edit (R5d-5): wires of names that
    /// remain stay, and a view hears of it (`Event::Ports`).
    pub(super) fn edit_ports(&mut self, id: NodeId, (inputs, outputs): PortLists) -> Result<(), EngineError> {
        self.topo.set_ports(self.types, id, inputs, outputs)?;
        self.topo.n_mut(id).failed_unchanged = false;
        self.fx.emit(Event::Ports(id));
        Ok(())
    }

    /// An edit of a parameter: set it, say so (`Event::Param`), and dirty
    /// the node and its downstream -- unless the engine is host-driven.
    /// An edit of a structure key reshapes the node first; a shape that
    /// cannot be built undoes the edit and returns the error.
    pub(super) fn set_param(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        let old = self.topo.node(id)?.store.value(id, name)?;
        self.topo.n_mut(id).store.set_quiet(id, name, value)?;
        if self.topo.n(id).structure_keys.iter().any(|k| k == name)
            && let Err(e) = self.reshape(id)
        {
            self.topo.n_mut(id).store.set_quiet(id, name, old)?;
            return Err(e);
        }
        self.fx.emit(Event::Param(id, name.to_string()));
        if !self.fx.host_driven {
            self.fx.set_dirty(self.topo, id);
        }
        Ok(())
    }

    // ── reshaping ────────────────────────────────────────────────

    /// Re-derive a dynamic node's facts from its structure keys and, if
    /// they moved, make the node match the shape they call for. Returns
    /// whether it changed shape. A static node, or one whose keys are not
    /// known yet, does not change. An error from the node's hooks leaves
    /// it as it was (`EngineError::Hook`).
    pub(super) fn reshape(&mut self, id: NodeId) -> Result<bool, EngineError> {
        let node = self.topo.node(id)?;
        let Some(hooks) = node.hooks.clone().filter(|_| !node.structure_keys.is_empty()) else {
            return Ok(false);
        };
        let Some(values) = effective_values(node) else { return Ok(false) };
        let hook_error = |name: &str, error| EngineError::Hook { node: id, name: name.into(), error };
        let facts = hooks.facts(&values).map_err(|e| hook_error("facts()", e))?;
        if facts == self.topo.n(id).facts {
            return Ok(false);
        }
        let shape = hooks.shape(&facts).map_err(|e| hook_error("structure()", e))?;
        self.apply_shape(id, shape, true);
        self.topo.n_mut(id).facts = facts;
        Ok(true)
    }

    /// Give a dynamic node the shape of saved `facts` outright, with no
    /// comparison and nothing parked (a load, an undone delete). A node
    /// whose host builds its shape itself only keeps the facts.
    pub(super) fn restore_shape(&mut self, id: NodeId, facts: Value) -> Result<(), EngineError> {
        let node = self.topo.node(id)?;
        let Some(hooks) = node.hooks.clone().filter(|_| !node.structure_keys.is_empty()) else {
            self.topo.n_mut(id).facts = facts;
            return Ok(());
        };
        let shape = hooks.shape(&facts).map_err(|error| EngineError::Hook {
            node: id,
            name: "structure()".into(),
            error,
        })?;
        self.apply_shape(id, shape, false);
        self.topo.n_mut(id).facts = facts;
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
            self.topo.unlink(*dst, input);
        }

        // 2. Ports: kept by name, retyped in place, removed with their wires.
        let ports =
            |list: &[PortSpec]| list.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect::<Vec<_>>();
        self.topo.set_ports(self.types, id, ports(&shape.inputs), ports(&shape.outputs)).expect("live node");

        // 3. Parameters, in the shape's order.
        let node = self.topo.n_mut(id);
        reshape_params(&mut node.store, shape.params, park);
        // 4. Values of outputs that went.
        node.cache.retain(|k, _| new_out.contains_key(k));
        node.store.last_valid.retain(|k, _| new_out.contains_key(k));
        node.store.port_defaults.retain(|k, _| new_out.contains_key(k));
        node.gathered.retain(|k, _| new_in.contains_key(k) || node.store.params.contains_key(k));
        node.failed_unchanged = false;
        if park {
            node.parked_wires.extend(parked);
        }

        let cut: Vec<(NodeId, String)> =
            orphaned.into_iter().chain(retype_cut.into_iter().filter(|(d, _)| *d != id)).collect();
        self.announce_cut(&cut);
        self.fx.emit(Event::Ports(id));
        self.fx.emit(Event::Shape(id));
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
        for p in &self.topo.n(id).inputs {
            let Some((src, out)) = &p.source else { continue };
            let carries =
                |ty| self.topo.port_type(*src, out, true).is_none_or(|s| self.types.can_connect(s, ty));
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
        for p in &self.topo.n(id).outputs {
            let new_ty = new_out.get(&p.name).copied();
            for (dst, input) in &p.targets {
                let carries = |ty| {
                    self.topo.port_type(*dst, input, false).is_none_or(|d| self.types.can_connect(ty, d))
                };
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
            if self.topo.contains(*dst) {
                self.fx.cut(self.topo, *dst, input);
            }
        }
    }

    /// A cut wire that fed another dynamic node's structure key hands its
    /// shape back to its control, as unplugging it would.
    fn hand_back_structure_keys(&mut self, cut: Vec<(NodeId, String)>) {
        for (dst, input) in cut {
            if self.topo.contains(dst) && self.topo.n(dst).structure_keys.contains(&input) {
                self.topo.n_mut(dst).gathered.shift_remove(&input);
                let _ = self.reshape(dst);
            }
        }
    }

    /// Reconnect the parked wires whose port the node has again, where the
    /// other end still exists, its input (or the node's) is free, and the
    /// types fit. A wire whose types do not fit yet stays parked (a later
    /// retype may fit); one whose other end is gone or rewired is dropped.
    fn unpark_wires(&mut self, id: NodeId) {
        let parked = std::mem::take(&mut self.topo.n_mut(id).parked_wires);
        let mut keep = Vec::new();
        for wire in parked {
            let here = self.topo.port_type(id, &wire.port, wire.output);
            let there = self.topo.port_type(wire.peer, &wire.peer_port, !wire.output);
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
            if self.topo.source_of(dst, &input).is_some() {
                continue; // rewired meanwhile: leave it
            }
            if !self.types.can_connect(src_ty, dst_ty) {
                keep.push(wire);
                continue;
            }
            let _ = self.connect(src, &out, dst, &input, false);
        }
        if self.topo.contains(id) {
            let node = self.topo.n_mut(id);
            keep.append(&mut node.parked_wires);
            node.parked_wires = keep;
        }
    }

    // ── rebinding to a new spec (P2) ─────────────────────────────

    /// Bind node *id* to *spec* and *kernel* in place (P2, reconcile; P4,
    /// a reload). The node keeps its id, uid, title, state and every wire
    /// into or out of a port the spec keeps; its ports and parameters
    /// become the spec's, kept ones keeping their values. Refused while a
    /// job holds the node's kernel.
    pub(super) fn rebind(
        &mut self,
        id: NodeId,
        spec: &NodeSpec,
        mut kernel: Box<dyn Kernel>,
    ) -> Result<(), EngineError> {
        if self.topo.node(id)?.computing {
            return Err(EngineError::NoNode(id));
        }
        kernel.placed(&self.topo.n(id).uid);
        kernel.titled(&self.topo.n(id).title);
        let shape =
            Shape { inputs: spec.inputs.clone(), outputs: spec.outputs.clone(), params: spec.params.clone() };
        self.apply_shape(id, shape, false);
        let hooks = kernel.hooks();
        let node = self.topo.n_mut(id);
        node.class_name = spec.class_name.clone();
        node.kernel = Some(kernel);
        node.hooks = hooks;
        node.opaque = false;
        node.manual = spec.manual;
        node.structure_keys = spec.structure_keys.clone();
        node.facts = spec.facts.clone();
        node.last_error = None;
        self.fx.emit(Event::Rebound(id));
        self.fx.set_dirty(self.topo, id);
        Ok(())
    }
}

/// What each structure key is now, as `StructureTracker.effective_values`
/// works it out: a control whose input is unconnected (or that has no
/// input) gives its value; a connected input gives its last gathered
/// upstream value, or its control's value until one has been seen. An
/// input with no control and no gathered value makes the answer
/// unknown (`None`): a node keeps its shape until real data arrives.
pub(super) fn effective_values(node: &Node) -> Option<ValueMap> {
    let mut values = ValueMap::new();
    for key in &node.structure_keys {
        let control = node.store.params.get(key).filter(|p| !matches!(p.role, Role::Output | Role::Action));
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
fn reshape_params(store: &mut ParamStore, specs: Vec<ParamSpec>, park: bool) {
    let mut old = std::mem::take(&mut store.params);
    let mut params = IndexMap::new();
    for spec in specs {
        let name = spec.name.clone();
        let param = match old.shift_remove(&spec.name) {
            Some(p) => kept_param(spec, p),
            None => new_param(store, spec),
        };
        params.insert(name, param);
    }
    let mut displays_gone: Vec<String> = Vec::new();
    for (name, p) in old {
        if park && p.persist {
            store.parked_values.insert(name.clone(), p.value);
        }
        if p.role == Role::Display {
            displays_gone.push(name);
        }
    }
    for name in &displays_gone {
        store.displays.shift_remove(name);
    }
    store.params = params;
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
fn new_param(store: &mut ParamStore, spec: ParamSpec) -> Param {
    let value = store.parked_values.remove(&spec.name).unwrap_or_else(|| spec.default.clone());
    if spec.role == Role::Display {
        store.displays.insert(spec.name.clone(), value.clone());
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

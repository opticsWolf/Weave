// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Parameter bindings: the mirror system's semantics without widgets.
//!
//! Weave's panel mirrors (V6 `panel/mirror_*`) clone a node's Qt
//! widgets into a dock and keep the pair in sync through
//! [`MirrorContract`]s: read/write callables, a value signal, display
//! properties, action forwarding, signal suppression on programmatic
//! writes. Most of that is about *which value goes where, when*, and none
//! of that needs Qt:
//!
//! * a **surface** is anything that shows one node's parameters: the node
//!   body on the canvas, a panel mirror, a future GPUI view;
//! * a write from a surface goes through the [`Document`] (validated by
//!   the engine, recorded in the undo history with the binding's
//!   coalescing rule) and is fanned out to every *other* surface of that
//!   node: the writer is never echoed (`suppress_on_write`);
//! * values that change any other way (undo, redo, a load, a kernel)
//!   reach every surface through [`Bindings::refresh`];
//! * displays and streams from the engine fan out to all surfaces;
//! * an action pressed on any surface is forwarded to the node
//!   (`wire_action_proxy`: mirrored buttons work);
//! * visibility/enabled flags and structure changes are per node, so a
//!   mirror follows them without knowing how the node decided.
//!
//! What stays in the view: widgets, layout, focus, a text field's draft.
//! A Qt mirror and a GPUI view are both thin renderers of these events.
//!
//! **Host-recorded writes.** A host that records widget edits itself (the
//! Qt canvas, whose undo manager owns the coalescing rules and baselines
//! of widget edits) asks [`Bindings::admit`] first, applies the edit its
//! own way, then reports it with [`Bindings::wrote`]: the same refusals
//! and the same fan-out as [`Bindings::write`], with the recording left to
//! the host. Changes the host makes itself reach the surfaces through
//! [`Bindings::show`], [`Bindings::push_display`] and
//! [`Bindings::push_stream`] (R5e).

use std::collections::{BTreeMap, HashMap};

use crate::document::{DocError, Document};
use crate::engine::{Engine, Event, NodeId};
use crate::history::{Coalesce, Pushed};
use crate::node::Role;
use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    /// The node's own body on the canvas.
    Node,
    /// A panel / dock mirror.
    Mirror,
}

/// One parameter as a surface needs it to build a control.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamView {
    pub name: String,
    pub role: Role,
    pub value: Value,
    pub visible: bool,
    pub enabled: bool,
}

/// What a surface must do. Drained by the host with [`Bindings::take_events`].
#[derive(Clone, Debug, PartialEq)]
pub enum BindingEvent {
    /// Show `value` for `name` (never sent to the surface that wrote it).
    Value { surface: SurfaceId, name: String, value: Value, seq: u64 },
    /// A display (status text) changed.
    Display { surface: SurfaceId, name: String, value: Value },
    /// A streamed value for an output.
    Stream { surface: SurfaceId, port: String, value: Value },
    /// Show / hide or enable / disable a control.
    Ui { surface: SurfaceId, name: String, visible: bool, enabled: bool },
    /// The node's parameters changed shape: rebuild from this list.
    Rebuild { surface: SurfaceId, params: Vec<ParamView> },
    /// An action pressed on `origin`, for the node's host to run.
    Action { uid: String, name: String, origin: SurfaceId },
    /// The node is gone; the surface should close.
    Closed { surface: SurfaceId },
}

#[derive(Debug, thiserror::Error)]
pub enum BindingError {
    #[error("no surface {0:?}")]
    NoSurface(SurfaceId),
    #[error("parameter {0:?} is read-only ({1})")]
    ReadOnly(String, &'static str),
    #[error("parameter {0:?} is disabled")]
    Disabled(String),
    #[error(transparent)]
    Doc(#[from] DocError),
}

#[derive(Clone, Debug)]
struct Surface {
    uid: String,
    kind: SurfaceKind,
}

#[derive(Clone, Copy, Debug)]
struct Flags {
    visible: bool,
    enabled: bool,
}

impl Default for Flags {
    fn default() -> Self {
        Flags { visible: true, enabled: true }
    }
}

#[derive(Default)]
pub struct Bindings {
    next: u32,
    surfaces: BTreeMap<SurfaceId, Surface>,
    /// Last value every surface of a node was told, per parameter: the
    /// baseline `refresh` compares against (`_widget_baselines`).
    shown: HashMap<(String, String), Value>,
    coalesce: HashMap<(String, String), Coalesce>,
    flags: HashMap<(String, String), Flags>,
    seq: u64,
    events: Vec<BindingEvent>,
}

impl Bindings {
    pub fn new() -> Self {
        Self::default()
    }

    fn surfaces_of(&self, uid: &str) -> Vec<SurfaceId> {
        self.surfaces.iter().filter(|(_, s)| s.uid == uid).map(|(id, _)| *id).collect()
    }

    pub fn surface_count(&self, uid: &str) -> usize {
        self.surfaces_of(uid).len()
    }

    fn view(&self, eng: &Engine, id: NodeId, uid: &str) -> Result<Vec<ParamView>, DocError> {
        Ok(eng
            .node(id)?
            .params()
            .iter()
            .filter(|(_, p)| p.role != Role::Output)
            .map(|(name, p)| {
                let f = self.flags.get(&(uid.to_string(), name.clone())).copied().unwrap_or_default();
                ParamView {
                    name: name.clone(),
                    role: p.role,
                    value: p.value.clone(),
                    visible: f.visible,
                    enabled: f.enabled,
                }
            })
            .collect())
    }

    /// Open a surface on node `uid`; returns its id and the parameters to
    /// build controls from (in declaration order).
    pub fn open(
        &mut self,
        doc: &mut Document,
        eng: &Engine,
        uid: &str,
        kind: SurfaceKind,
    ) -> Result<(SurfaceId, Vec<ParamView>), BindingError> {
        let id = doc.resolve(eng, uid)?;
        // Flags the host has not set start from the engine's (a hook's
        // `ui.set_enabled`, an action declared disabled).
        for (name, p) in eng.node(id).map(|n| n.params()).map_err(DocError::from)? {
            self.flags
                .entry((uid.to_string(), name.clone()))
                .or_insert(Flags { visible: true, enabled: p.enabled });
        }
        let params = self.view(eng, id, uid)?;
        for p in &params {
            self.shown.entry((uid.to_string(), p.name.clone())).or_insert_with(|| p.value.clone());
        }
        self.next += 1;
        let sid = SurfaceId(self.next);
        self.surfaces.insert(sid, Surface { uid: uid.to_string(), kind });
        Ok((sid, params))
    }

    pub fn close(&mut self, surface: SurfaceId) {
        if let Some(s) = self.surfaces.remove(&surface) {
            if self.surface_count(&s.uid) == 0 {
                self.shown.retain(|(u, _), _| u != &s.uid);
            }
        }
    }

    pub fn kind(&self, surface: SurfaceId) -> Option<SurfaceKind> {
        self.surfaces.get(&surface).map(|s| s.kind)
    }

    /// How edits of `uid.name` fold in the undo history
    /// (`WidgetBinding.coalesce_undo`).
    pub fn set_coalesce(&mut self, uid: &str, name: &str, coalesce: Coalesce) {
        self.coalesce.insert((uid.into(), name.into()), coalesce);
    }

    /// Whether a user edit of `name` on `surface` may go ahead: refused for
    /// a display or an output and for a disabled control. Returns the
    /// node's uid and whether the engine holds a parameter of that name
    /// (`false`: a control the host keeps, such as a table on a shared
    /// model). Applies nothing.
    pub fn admit(
        &mut self,
        doc: &mut Document,
        eng: &Engine,
        surface: SurfaceId,
        name: &str,
    ) -> Result<(String, bool), BindingError> {
        let uid = self.surfaces.get(&surface).ok_or(BindingError::NoSurface(surface))?.uid.clone();
        let id = doc.resolve(eng, &uid)?;
        let role = eng.node(id).map(|n| n.params()).map_err(DocError::from)?.get(name).map(|p| p.role);
        match role {
            Some(Role::Display) => return Err(BindingError::ReadOnly(name.into(), "display")),
            Some(Role::Output) => return Err(BindingError::ReadOnly(name.into(), "output")),
            Some(Role::Action) => return Err(BindingError::ReadOnly(name.into(), "action")),
            _ => {}
        }
        if !self.flags.get(&(uid.clone(), name.to_string())).copied().unwrap_or_default().enabled {
            return Err(BindingError::Disabled(name.into()));
        }
        Ok((uid, role.is_some()))
    }

    /// A user edit on `surface` that the host applied and recorded itself,
    /// after [`Bindings::admit`] let it through (the Qt canvas: its undo
    /// manager keeps the coalescing rules and baselines of widget edits).
    /// Shown on every other surface of the node, never the writer.
    pub fn wrote(&mut self, surface: SurfaceId, name: &str, value: Value) -> Result<(), BindingError> {
        let uid = self.surfaces.get(&surface).ok_or(BindingError::NoSurface(surface))?.uid.clone();
        self.fan_out_value(&uid, name, value, Some(surface));
        Ok(())
    }

    /// The host changed `uid.name` itself (its own widget, an undo it ran,
    /// a kernel's write-back): every surface shows it, unless they were
    /// already shown exactly this value. Returns whether anything was sent.
    pub fn show(&mut self, uid: &str, name: &str, value: Value) -> bool {
        if self.surface_count(uid) == 0 {
            return false;
        }
        if self.shown.get(&(uid.to_string(), name.to_string())) == Some(&value) {
            return false;
        }
        self.fan_out_value(uid, name, value, None);
        true
    }

    /// A display the host computed (a status text, a progress value):
    /// to every surface of the node. Displays are not recorded.
    pub fn push_display(&mut self, uid: &str, name: &str, value: Value) {
        for sid in self.surfaces_of(uid) {
            self.events.push(BindingEvent::Display { surface: sid, name: name.into(), value: value.clone() });
        }
    }

    /// A streamed preview the host produced for `port`: to every surface.
    pub fn push_stream(&mut self, uid: &str, port: &str, value: Value) {
        for sid in self.surfaces_of(uid) {
            self.events.push(BindingEvent::Stream { surface: sid, port: port.into(), value: value.clone() });
        }
    }

    /// The visibility and enabled flags a surface should start from.
    pub fn ui(&self, uid: &str, name: &str) -> (bool, bool) {
        let f = self.flags.get(&(uid.to_string(), name.to_string())).copied().unwrap_or_default();
        (f.visible, f.enabled)
    }

    /// A user edit on `surface`: validate, apply through the document
    /// (recorded for undo), and show it on every other surface of the node.
    pub fn write(
        &mut self,
        doc: &mut Document,
        eng: &mut Engine,
        surface: SurfaceId,
        name: &str,
        value: Value,
        now: u64,
    ) -> Result<Option<Pushed>, BindingError> {
        let (uid, held) = self.admit(doc, eng, surface, name)?;
        if !held {
            let id = doc.resolve(eng, &uid)?;
            return Err(DocError::Engine(crate::engine::EngineError::NoParam(id, name.into())).into());
        }
        let key = (uid.clone(), name.to_string());
        let coalesce = self.coalesce.get(&key).copied().unwrap_or(Coalesce::Window);
        let pushed = doc.set_param(eng, &uid, name, value, coalesce, now)?;
        // What the engine holds now (it may have normalised the value).
        let id = doc.resolve(eng, &uid)?;
        let stored = eng.node(id).and_then(|n| n.param(name)).map_err(DocError::from)?;
        self.fan_out_value(&uid, name, stored, Some(surface));
        Ok(pushed)
    }

    fn fan_out_value(&mut self, uid: &str, name: &str, value: Value, except: Option<SurfaceId>) {
        self.seq += 1;
        let seq = self.seq;
        self.shown.insert((uid.to_string(), name.to_string()), value.clone());
        for sid in self.surfaces_of(uid) {
            if Some(sid) != except {
                self.events.push(BindingEvent::Value {
                    surface: sid,
                    name: name.into(),
                    value: value.clone(),
                    seq,
                });
            }
        }
    }

    /// An action (button) pressed on `surface`, forwarded to the node.
    pub fn invoke(&mut self, surface: SurfaceId, name: &str) -> Result<(), BindingError> {
        let uid = self.surfaces.get(&surface).ok_or(BindingError::NoSurface(surface))?.uid.clone();
        if !self.flags.get(&(uid.clone(), name.to_string())).copied().unwrap_or_default().enabled {
            return Err(BindingError::Disabled(name.into()));
        }
        self.events.push(BindingEvent::Action { uid, name: name.into(), origin: surface });
        Ok(())
    }

    /// An action pressed on `surface`, run by the engine (C2): for a front
    /// end with no runner of its own (a GPUI view, a control-API client).
    /// Refused for a disabled action. What the handler changes reaches
    /// every surface through [`Bindings::refresh`] and
    /// [`Bindings::on_engine_events`]; its control edits are one undo step
    /// ([`Document::press`]).
    pub fn press(
        &mut self,
        doc: &mut Document,
        eng: &mut Engine,
        surface: SurfaceId,
        name: &str,
        now: u64,
    ) -> Result<Option<Pushed>, BindingError> {
        let uid = self.surfaces.get(&surface).ok_or(BindingError::NoSurface(surface))?.uid.clone();
        // The engine holds an action's flag (a hook may have changed it
        // since the surfaces were last told).
        let id = doc.resolve(eng, &uid)?;
        let enabled = match eng.node(id).and_then(|n| n.is_enabled(name)) {
            Ok(enabled) => enabled,
            Err(_) => self.flags.get(&(uid.clone(), name.to_string())).copied().unwrap_or_default().enabled,
        };
        if !enabled {
            return Err(BindingError::Disabled(name.into()));
        }
        Ok(doc.press(eng, &uid, name, now)?)
    }

    /// The node changed a control's visibility or enabled state.
    pub fn set_ui(&mut self, uid: &str, name: &str, visible: bool, enabled: bool) {
        self.flags.insert((uid.into(), name.into()), Flags { visible, enabled });
        for sid in self.surfaces_of(uid) {
            self.events.push(BindingEvent::Ui { surface: sid, name: name.into(), visible, enabled });
        }
    }

    /// The node's parameters were added, removed or retyped: every
    /// surface rebuilds (`_on_structure_changed`).
    pub fn structure_changed(
        &mut self,
        doc: &mut Document,
        eng: &Engine,
        uid: &str,
    ) -> Result<(), BindingError> {
        let id = doc.resolve(eng, uid)?;
        // Controls that came start from the engine's flags; those that went
        // forget theirs.
        let live = eng.node(id).map(|n| n.params()).map_err(DocError::from)?;
        self.flags.retain(|(u, n), _| u != uid || live.contains_key(n));
        for (name, p) in live {
            self.flags
                .entry((uid.to_string(), name.clone()))
                .or_insert(Flags { visible: true, enabled: p.enabled });
        }
        let params = self.view(eng, id, uid)?;
        self.shown.retain(|(u, _), _| u != uid);
        for p in &params {
            self.shown.insert((uid.to_string(), p.name.clone()), p.value.clone());
        }
        for sid in self.surfaces_of(uid) {
            self.events.push(BindingEvent::Rebuild { surface: sid, params: params.clone() });
        }
        Ok(())
    }

    /// Bring every surface up to date with the engine: values changed by
    /// undo, redo, loads or kernels; nodes that disappeared close their
    /// surfaces. Cheap: only bound nodes are read.
    pub fn refresh(&mut self, doc: &mut Document, eng: &Engine) {
        let uids: Vec<String> = {
            let mut u: Vec<String> = self.surfaces.values().map(|s| s.uid.clone()).collect();
            u.sort();
            u.dedup();
            u
        };
        for uid in uids {
            let Ok(id) = doc.resolve(eng, &uid) else {
                for sid in self.surfaces_of(&uid) {
                    self.surfaces.remove(&sid);
                    self.events.push(BindingEvent::Closed { surface: sid });
                }
                self.shown.retain(|(u, _), _| u != &uid);
                continue;
            };
            let Ok(params) = eng.node(id).map(|n| n.params()) else { continue };
            let changed: Vec<(String, Value)> = params
                .iter()
                .filter(|(_, p)| !matches!(p.role, Role::Output | Role::Display))
                .filter(|(n, p)| self.shown.get(&(uid.clone(), (*n).clone())) != Some(&p.value))
                .map(|(n, p)| (n.clone(), p.value.clone()))
                .collect();
            for (name, value) in changed {
                self.fan_out_value(&uid, &name, value, None);
            }
        }
    }

    /// Route engine events (drained by the host with `take_events`):
    /// displays and streams go to every surface of their node.
    pub fn on_engine_events(&mut self, doc: &mut Document, eng: &mut Engine, events: &[Event]) {
        for ev in events {
            if let Event::Shape(id) = ev {
                // A dynamic node changed shape (R6): every surface rebuilds.
                let Ok(uid) = eng.node(*id).map(|n| n.uid()).map(str::to_string) else { continue };
                if self.surface_count(&uid) > 0 {
                    let _ = self.structure_changed(doc, eng, &uid);
                }
                continue;
            }
            if let Event::Ui(id, name) = ev {
                // A hook greyed out a control or relabelled an action.
                let Ok(uid) = eng.node(*id).map(|n| n.uid()).map(str::to_string) else { continue };
                let Some(param) = eng.node(*id).map(|n| n.params()).ok().and_then(|p| p.get(name).cloned())
                else {
                    continue;
                };
                let key = (uid.clone(), name.clone());
                let visible = self.flags.get(&key).is_none_or(|f| f.visible);
                if self.flags.get(&key).map(|f| f.enabled) != Some(param.enabled) {
                    self.set_ui(&uid, name, visible, param.enabled);
                }
                if param.role == Role::Action {
                    self.show(&uid, name, param.value);
                }
                continue;
            }
            let Event::Display(id, name) = ev else { continue };
            let Ok(uid) = eng.node(*id).map(|n| n.uid()).map(str::to_string) else { continue };
            let Some(value) = eng.node(*id).map(|n| n.displays()).ok().and_then(|d| d.get(name).cloned())
            else {
                continue;
            };
            for sid in self.surfaces_of(&uid) {
                self.events.push(BindingEvent::Display {
                    surface: sid,
                    name: name.clone(),
                    value: value.clone(),
                });
            }
        }
        // Streams are taken, not peeked: every surface gets each one once.
        let bound: Vec<String> = self.surfaces.values().map(|s| s.uid.clone()).collect();
        let mut seen = std::collections::HashSet::new();
        for uid in bound {
            if !seen.insert(uid.clone()) {
                continue;
            }
            let Ok(id) = doc.resolve(eng, &uid) else { continue };
            let Ok(streams) = eng.node_mut(id).and_then(|mut n| n.take_streams()) else { continue };
            for (port, value) in streams {
                for sid in self.surfaces_of(&uid) {
                    self.events.push(BindingEvent::Stream {
                        surface: sid,
                        port: port.clone(),
                        value: value.clone(),
                    });
                }
            }
        }
    }

    pub fn take_events(&mut self) -> Vec<BindingEvent> {
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::kernels::Catalog;

    struct T {
        eng: Engine,
        doc: Document,
        b: Bindings,
        now: u64,
    }

    impl T {
        fn new() -> Self {
            let mut eng = Engine::new();
            eng.events().record_events(true);
            T { eng, doc: Document::new(Arc::new(Catalog::builtin())), b: Bindings::new(), now: 0 }
        }
        fn settle(&mut self) {
            for _ in 0..6 {
                self.now += 1;
                self.doc.tick(&self.eng, self.now);
            }
        }
        fn node(&mut self) -> String {
            let uid = self.doc.add_node(&mut self.eng, "PythonArithmeticNode", (0.0, 0.0), self.now).unwrap();
            self.settle();
            uid
        }
        fn values_for(&mut self, s: SurfaceId) -> Vec<(String, Value)> {
            self.b
                .take_events()
                .into_iter()
                .filter_map(|e| match e {
                    BindingEvent::Value { surface, name, value, .. } if surface == s => Some((name, value)),
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn open_gives_the_controls_in_declaration_order() {
        let mut t = T::new();
        let uid = t.node();
        let (_, params) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"op") && names.contains(&"B"), "{names:?}");
        assert!(params.iter().all(|p| p.visible && p.enabled));
    }

    #[test]
    fn a_write_reaches_the_other_surfaces_and_not_the_writer() {
        let mut t = T::new();
        let uid = t.node();
        let (node, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let (mirror, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        t.b.write(&mut t.doc, &mut t.eng, mirror, "B", Value::Float(7.0), t.now).unwrap();
        let events = t.b.take_events();
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], BindingEvent::Value { surface, name, value: Value::Float(v), .. }
            if *surface == node && name == "B" && *v == 7.0));
        let id = t.doc.resolve(&t.eng, &uid).unwrap();
        assert_eq!(t.eng.node(id).and_then(|n| n.param("B")).unwrap(), Value::Float(7.0));
    }

    #[test]
    fn undo_reaches_every_surface_through_refresh() {
        let mut t = T::new();
        let uid = t.node();
        let (node, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let (mirror, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        t.b.write(&mut t.doc, &mut t.eng, node, "B", Value::Float(9.0), t.now).unwrap();
        t.settle();
        t.b.take_events();
        t.doc.undo(&mut t.eng, t.now).unwrap();
        t.b.refresh(&mut t.doc, &t.eng);
        let ev = t.b.take_events();
        let to = |s: SurfaceId| {
            ev.iter().any(
                |e| matches!(e, BindingEvent::Value { surface, name, .. } if *surface == s && name == "B"),
            )
        };
        assert!(to(node) && to(mirror), "{ev:?}");
        t.b.refresh(&mut t.doc, &t.eng);
        assert!(t.b.take_events().is_empty(), "nothing changed, nothing sent");
    }

    #[test]
    fn displays_are_read_only_and_fan_out() {
        let mut t = T::new();
        let a = t.doc.add_node(&mut t.eng, "Constant", (0.0, 0.0), t.now).unwrap();
        let m = t.node();
        let (eng, doc, now) = (&mut t.eng, &mut t.doc, t.now);
        doc.set_param(eng, &a, "value", Value::Float(1.0), Coalesce::Window, now).unwrap();
        doc.connect(eng, &a, "out", &m, "A", now).unwrap();
        let (s1, params) = t.b.open(&mut t.doc, &t.eng, &m, SurfaceKind::Node).unwrap();
        let (s2, _) = t.b.open(&mut t.doc, &t.eng, &m, SurfaceKind::Mirror).unwrap();
        let display = params.iter().find(|p| p.role == Role::Display).expect("status display");
        assert_eq!(display.name, "status");
        assert!(matches!(
            t.b.write(&mut t.doc, &mut t.eng, s1, "status", Value::Str("x".into()), t.now),
            Err(BindingError::ReadOnly(..))
        ));
        let mid = t.doc.resolve(&t.eng, &m).unwrap();
        t.eng.events().take_events();
        t.eng.request(mid, "result").unwrap();
        let engine_events = t.eng.events().take_events();
        t.b.on_engine_events(&mut t.doc, &mut t.eng, &engine_events);
        let ev = t.b.take_events();
        let displays: Vec<SurfaceId> = ev
            .iter()
            .filter_map(|e| match e {
                BindingEvent::Display { surface, .. } => Some(*surface),
                _ => None,
            })
            .collect();
        assert!(engine_events.iter().any(|e| matches!(e, Event::Display(..))));
        assert!(displays.contains(&s1) && displays.contains(&s2), "{ev:?}");
        assert!(ev.iter().any(
            |e| matches!(e, BindingEvent::Display { value: Value::Str(s), .. } if s.starts_with("Result"))
        ));
    }

    #[test]
    fn actions_are_forwarded_to_the_node_and_disabled_controls_refuse() {
        let mut t = T::new();
        let uid = t.node();
        let (mirror, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        t.b.invoke(mirror, "reset").unwrap();
        assert_eq!(
            t.b.take_events(),
            vec![BindingEvent::Action { uid: uid.clone(), name: "reset".into(), origin: mirror }]
        );
        t.b.set_ui(&uid, "B", true, false);
        assert!(matches!(
            t.b.write(&mut t.doc, &mut t.eng, mirror, "B", Value::Float(1.0), t.now),
            Err(BindingError::Disabled(_))
        ));
        let ev = t.b.take_events();
        assert_eq!(
            ev,
            vec![BindingEvent::Ui { surface: mirror, name: "B".into(), visible: true, enabled: false }]
        );
    }

    #[test]
    fn a_coalescing_binding_folds_a_slow_run_into_one_undo_step() {
        let mut t = T::new();
        let uid = t.node();
        let (s, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        t.b.set_coalesce(&uid, "op", Coalesce::Run);
        for op in ["Add (A + B)", "Subtract (A - B)", "Multiply (A * B)"] {
            t.now += 5_000;
            t.b.write(&mut t.doc, &mut t.eng, s, "op", op.into(), t.now).unwrap();
            t.settle();
        }
        assert_eq!(t.doc.history().undo_len(), 2, "add node + one run");
    }

    #[test]
    fn removing_the_node_closes_its_surfaces_and_undo_can_reopen() {
        let mut t = T::new();
        let uid = t.node();
        let (s1, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let (s2, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        t.doc.remove_nodes(&mut t.eng, std::slice::from_ref(&uid), t.now).unwrap();
        t.settle();
        t.b.refresh(&mut t.doc, &t.eng);
        let ev = t.b.take_events();
        assert!(
            ev.contains(&BindingEvent::Closed { surface: s1 })
                && ev.contains(&BindingEvent::Closed { surface: s2 })
        );
        assert_eq!(t.b.surface_count(&uid), 0);
        t.doc.undo(&mut t.eng, t.now).unwrap();
        assert!(t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).is_ok());
    }

    #[test]
    fn a_mirror_writing_while_the_node_writes_ends_in_one_state() {
        let mut t = T::new();
        let uid = t.node();
        let (node, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let (mirror, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        t.b.write(&mut t.doc, &mut t.eng, node, "B", Value::Float(1.0), t.now).unwrap();
        t.b.write(&mut t.doc, &mut t.eng, mirror, "B", Value::Float(2.0), t.now).unwrap();
        let node_saw = t.values_for(node);
        assert_eq!(node_saw, vec![("B".to_string(), Value::Float(2.0))]);
        let id = t.doc.resolve(&t.eng, &uid).unwrap();
        assert_eq!(t.eng.node(id).and_then(|n| n.param("B")).unwrap(), Value::Float(2.0));
    }

    #[test]
    fn a_host_recorded_write_is_admitted_and_fanned_out_without_recording() {
        let mut t = T::new();
        let uid = t.node();
        let (node, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let (mirror, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        let depth = t.doc.history().undo_len();
        assert_eq!(t.b.admit(&mut t.doc, &t.eng, mirror, "B").unwrap(), (uid.clone(), true));
        assert_eq!(t.b.admit(&mut t.doc, &t.eng, mirror, "table").unwrap(), (uid.clone(), false));
        assert!(matches!(t.b.admit(&mut t.doc, &t.eng, mirror, "status"), Err(BindingError::ReadOnly(..))));
        t.b.wrote(mirror, "B", Value::Float(3.0)).unwrap();
        assert_eq!(t.values_for(node), vec![("B".to_string(), Value::Float(3.0))]);
        assert_eq!(t.doc.history().undo_len(), depth, "the host records it, not the core");
        // The host's own echo of that edit is not sent again.
        assert!(!t.b.show(&uid, "B", Value::Float(3.0)));
        t.b.set_ui(&uid, "B", true, false);
        assert!(matches!(t.b.admit(&mut t.doc, &t.eng, mirror, "B"), Err(BindingError::Disabled(_))));
        assert_eq!(t.b.ui(&uid, "B"), (true, false));
    }

    #[test]
    fn host_changes_reach_every_surface() {
        let mut t = T::new();
        let uid = t.node();
        let (s1, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let (s2, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        assert!(t.b.show(&uid, "B", Value::Float(5.0)));
        t.b.push_display(&uid, "status", Value::str("busy"));
        t.b.push_stream(&uid, "result", Value::Float(0.5));
        let ev = t.b.take_events();
        for s in [s1, s2] {
            assert!(ev.iter().any(|e| matches!(e, BindingEvent::Value { surface, .. } if *surface == s)));
            assert!(ev.iter().any(|e| matches!(e, BindingEvent::Display { surface, .. } if *surface == s)));
            assert!(ev.iter().any(|e| matches!(e, BindingEvent::Stream { surface, .. } if *surface == s)));
        }
        assert!(!t.b.show("not-bound", "B", Value::Float(1.0)), "no surface, nothing sent");
    }

    #[test]
    fn structure_changes_rebuild_every_surface() {
        let mut t = T::new();
        let uid = t.node();
        let (s1, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Node).unwrap();
        let (s2, _) = t.b.open(&mut t.doc, &t.eng, &uid, SurfaceKind::Mirror).unwrap();
        t.b.structure_changed(&mut t.doc, &t.eng, &uid).unwrap();
        let rebuilt: Vec<SurfaceId> =
            t.b.take_events()
                .into_iter()
                .filter_map(|e| match e {
                    BindingEvent::Rebuild { surface, .. } => Some(surface),
                    _ => None,
                })
                .collect();
        assert_eq!(rebuilt, vec![s1, s2]);
    }
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What a node is to the engine: a declaration plus a kernel.
//!
//! * [`NodeSpec`] -- ports and parameters, the declarative half.  It is
//!   the Rust form of a `weave.spec.NodeDef`'s static layout: the Python
//!   bindings build one from a definition, and native kernels ship one.
//! * [`Kernel`] -- `compute(inputs, ctx)`, the logic half.  Native
//!   kernels implement it in Rust; the bindings implement it by calling
//!   a Python object's `compute`.
//! * [`Hooks`] -- the main-thread half: `Action` handlers and
//!   `on_finished`, run by the engine with a [`Ui`] (`NodeUI`) that
//!   records what they ask (C2), and a dynamic node's `facts` and
//!   [`Shape`] (R6).
//!
//! A kernel is `Send`: the engine may move it to a worker thread for one
//! computation and back (see `Engine::prepare` / `Job::run`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::value::{Value, ValueMap};

/// How a parameter takes part in input gathering -- `PortRole` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Backs the input port of the same name while it is unconnected.
    Bidirectional,
    /// Same fallback as `Bidirectional`.
    Input,
    /// Node-local configuration, added to the inputs under its name.
    Internal,
    /// Read-only output (status text); never an input.
    Display,
    /// Producer-side value; never an input.
    Output,
    /// A button (`Action`): its value is its label. Never an input, never
    /// saved; pressing it runs the node's [`Hooks::on_action`] (C2).
    Action,
}

impl Role {
    pub fn parse(name: &str) -> Option<Role> {
        Some(match name.to_ascii_uppercase().as_str() {
            "BIDIRECTIONAL" => Role::Bidirectional,
            "INPUT" => Role::Input,
            "INTERNAL" => Role::Internal,
            "DISPLAY" => Role::Display,
            "OUTPUT" => Role::Output,
            "ACTION" => Role::Action,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Bidirectional => "BIDIRECTIONAL",
            Role::Input => "INPUT",
            Role::Internal => "INTERNAL",
            Role::Display => "DISPLAY",
            Role::Output => "OUTPUT",
            Role::Action => "ACTION",
        }
    }

    /// Whether the parameter stands in for an unconnected input port.
    pub fn backs_input(self) -> bool {
        matches!(self, Role::Bidirectional | Role::Input)
    }
}

/// `weave.engine.enums.NodeState`.
///
/// The wire name and the parser both come from the variant list:
/// `IntoStaticStr` spells a state `NORMAL`, and `EnumString` reads one back
/// case-insensitively, as a `.weave` file may have saved it in any case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum NodeState {
    Normal,
    Passthrough,
    Disabled,
    Computing,
    Error,
}

impl NodeState {
    pub fn parse(name: &str) -> Option<NodeState> {
        <NodeState as std::str::FromStr>::from_str(name).ok()
    }

    pub fn name(self) -> &'static str {
        self.into()
    }
}

/// `weave.engine.enums.DisabledBehavior`: what a disabled node serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisabledBehavior {
    UseLastValid,
    UseNone,
    UseDefault,
    PropagateDisabled,
}

impl DisabledBehavior {
    pub fn parse(name: &str) -> Option<DisabledBehavior> {
        Some(match name.to_ascii_uppercase().as_str() {
            "USE_LAST_VALID" => DisabledBehavior::UseLastValid,
            "USE_NONE" => DisabledBehavior::UseNone,
            "USE_DEFAULT" => DisabledBehavior::UseDefault,
            "PROPAGATE_DISABLED" => DisabledBehavior::PropagateDisabled,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            DisabledBehavior::UseLastValid => "USE_LAST_VALID",
            DisabledBehavior::UseNone => "USE_NONE",
            DisabledBehavior::UseDefault => "USE_DEFAULT",
            DisabledBehavior::PropagateDisabled => "PROPAGATE_DISABLED",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PortSpec {
    pub name: String,
    /// Port type name as declared (`"float"`, `"any"`); resolved through
    /// the engine's `TypeRegistry`.
    pub datatype: String,
}

#[derive(Clone, Debug)]
pub struct ParamSpec {
    pub name: String,
    pub role: Role,
    pub default: Value,
    /// Saved with the node (`widget_data`).  Value controls are;
    /// displays and actions are not.
    pub persist: bool,
    /// Whether the control starts enabled (`Action(..., enabled=False)`).
    pub enabled: bool,
    /// How many recent paths a path control keeps (`Path(history=N)`);
    /// 0 keeps none.
    pub history: usize,
}

/// A node's declaration: the static layout of a `NodeDef`.
#[derive(Clone, Debug, Default)]
pub struct NodeSpec {
    /// Class name saved in graph files (`"ScalarMath"`).
    pub class_name: String,
    pub title: String,
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
    pub params: Vec<ParamSpec>,
    /// Runs only when triggered (`Execution.MANUAL` / `THREADED_MANUAL`).
    pub manual: bool,
    /// The inputs and parameters whose values decide the node's shape
    /// (`NodeDef.structure_keys`); empty for a static node. A dynamic node's
    /// [`Hooks`] turn their values into facts and the facts into a
    /// [`Shape`], which the engine applies (R6).
    pub structure_keys: Vec<String>,
    /// The facts the ports and parameters above were built for (`None`
    /// for a static node).
    pub facts: Value,
    /// Palette metadata for a kernel that has no Python definition to
    /// carry it (a plugin's compiled-in kernel): class, subclass and a
    /// description, as `node_class`, `node_subclass`, `node_description`.
    pub about: Option<About>,
}

/// What the palette and the declaration lint read about a native kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub class: String,
    pub subclass: Option<String>,
    pub description: String,
    pub tags: Vec<String>,
}

impl NodeSpec {
    pub fn new(class_name: &str) -> Self {
        NodeSpec { class_name: class_name.into(), title: class_name.into(), ..Default::default() }
    }
    pub fn input(mut self, name: &str, datatype: &str) -> Self {
        self.inputs.push(PortSpec { name: name.into(), datatype: datatype.into() });
        self
    }
    /// The palette metadata ([`About`]).
    pub fn about(mut self, class: &str, subclass: Option<&str>, description: &str, tags: &[&str]) -> Self {
        self.about = Some(About {
            class: class.into(),
            subclass: subclass.map(str::to_string),
            description: description.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        });
        self
    }
    /// The title a fresh node gets (the class name otherwise).
    pub fn titled(mut self, title: &str) -> Self {
        self.title = title.into();
        self
    }
    pub fn output(mut self, name: &str, datatype: &str) -> Self {
        self.outputs.push(PortSpec { name: name.into(), datatype: datatype.into() });
        self
    }
    pub fn param(mut self, name: &str, role: Role, default: impl Into<Value>) -> Self {
        let persist = !matches!(role, Role::Display | Role::Action);
        self.params.push(ParamSpec {
            name: name.into(),
            role,
            default: default.into(),
            persist,
            enabled: true,
            history: 0,
        });
        self
    }
    /// An action (a button) labelled `label`.
    pub fn action(mut self, name: &str, label: &str, enabled: bool) -> Self {
        self.params.push(ParamSpec {
            name: name.into(),
            role: Role::Action,
            default: Value::str(label),
            persist: false,
            enabled,
            history: 0,
        });
        self
    }
    pub fn title(mut self, title: &str) -> Self {
        self.title = title.into();
        self
    }
    pub fn manual(mut self, manual: bool) -> Self {
        self.manual = manual;
        self
    }
    /// A dynamic node: `keys` decide its shape, which is now the one for `facts`.
    pub fn dynamic(mut self, keys: &[&str], facts: Value) -> Self {
        self.structure_keys = keys.iter().map(|k| k.to_string()).collect();
        self.facts = facts;
        self
    }
}

/// A dynamic node's whole shape for one set of facts: every port and
/// parameter, static and dynamic, in order (R6). The engine makes the node
/// match it, keeping what survives by name (wires, values, flags) and
/// parking what goes, so a shape that brings it back gets it back.
#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
    pub params: Vec<ParamSpec>,
}

/// What `compute()` returned, before normalization.
#[derive(Clone, Debug)]
pub enum KernelOutput {
    /// `{port: value}`.
    Map(ValueMap),
    /// A bare value: allowed for a single-output node.
    Scalar(Value),
    /// `None`: no outputs.
    Nothing,
    /// The kernel started work elsewhere and returns now: `token` names that
    /// run, for [`Kernel::cancel_detached`]. The node stays busy -- the
    /// compute pool is free -- until the task sends the run's ending
    /// ([`DetachedOutcome`]) through the [`LiveHandle`] the kernel took from
    /// its [`Context`].
    Detached { token: String },
}

/// A failed computation: the message and, if the kernel has one, a
/// traceback (the Python bindings fill it from the exception).
#[derive(Clone, Debug)]
pub struct KernelError {
    pub message: String,
    pub traceback: Option<String>,
    /// The host's error object (a Python exception), handed back as is.
    pub payload: Option<Value>,
    /// `true` when this node failed only because an upstream node failed.
    pub upstream: bool,
    /// `true` when the node stopped because cancellation was requested.
    pub cancelled: bool,
}

impl KernelError {
    pub fn new(message: impl Into<String>) -> Self {
        KernelError {
            message: message.into(),
            traceback: None,
            payload: None,
            upstream: false,
            cancelled: false,
        }
    }

    pub fn upstream(message: impl Into<String>) -> Self {
        KernelError { upstream: true, ..Self::new(message) }
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        KernelError { cancelled: true, ..Self::new(message) }
    }
}

impl std::fmt::Display for KernelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// An effect emitted mid-compute on [`Context`] when a live sink is attached.
///
/// The last effect of a detached run is [`LiveEffect::Complete`]: the run's
/// [`DetachedOutcome`], which the engine applies as it applies a finished
/// job, if the run is still the node's current one. Boxed, because an ending
/// (outputs, pulses, displays and state) is far larger than a display.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveEffect {
    Display { name: String, value: Value },
    Progress { percent: i32 },
    Stream { port: String, value: Value },
    Complete(Box<DetachedOutcome>),
}

/// How a detached run ended: what its task sends back over the live channel,
/// and what `Engine::finish_detached` applies.
#[derive(Clone, Debug, PartialEq)]
pub enum DetachedOutcome {
    /// The run finished: its outputs, the pulses it fires, the displays it
    /// leaves, and the kernel state to keep (as `logic_state`).
    Complete {
        outputs: ValueMap,
        pulses: Vec<(String, Value)>,
        displays: Vec<(String, Value)>,
        state: Option<Value>,
    },
    /// The run raised: why, and the traceback if the kernel has one.
    Failed { message: String, traceback: Option<String> },
}

impl DetachedOutcome {
    /// The run finished with `outputs` and nothing else.
    pub fn done(outputs: ValueMap) -> Self {
        DetachedOutcome::Complete { outputs, pulses: Vec::new(), displays: Vec::new(), state: None }
    }

    /// The run raised `error`.
    pub fn failed(error: &KernelError) -> Self {
        DetachedOutcome::Failed { message: error.message.clone(), traceback: error.traceback.clone() }
    }
}

/// One live effect tagged with the originating node and its monotonic `run_gen`.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveFrame {
    pub node: crate::engine::NodeId,
    pub run_gen: u64,
    pub effect: LiveEffect,
}

/// A cloneable handle to the node's live channel, tagged `(node, run_gen)`:
/// what a kernel hands the task it started so the task's `display`,
/// `progress` and `stream` frames, and finally the run's
/// [`DetachedOutcome`], reach the engine the way a job's own effects do.
#[derive(Clone, Debug)]
pub struct LiveHandle {
    pub node: crate::engine::NodeId,
    pub run_gen: u64,
    tx: std::sync::mpsc::Sender<LiveFrame>,
}

impl LiveHandle {
    pub fn new(node: crate::engine::NodeId, run_gen: u64, tx: std::sync::mpsc::Sender<LiveFrame>) -> Self {
        LiveHandle { node, run_gen, tx }
    }

    /// Whether the engine still listens (false once the channel is gone).
    fn send(&self, effect: LiveEffect) -> bool {
        self.tx.send(LiveFrame { node: self.node, run_gen: self.run_gen, effect }).is_ok()
    }

    pub fn display(&self, name: &str, value: impl Into<Value>) -> bool {
        self.send(LiveEffect::Display { name: name.to_string(), value: value.into() })
    }

    pub fn progress(&self, percent: i32) -> bool {
        self.send(LiveEffect::Progress { percent })
    }

    pub fn stream(&self, port: &str, value: Value) -> bool {
        self.send(LiveEffect::Stream { port: port.to_string(), value })
    }

    /// Send the run's ending: what the engine applies in place of a job's
    /// result. A frame for a run the node no longer owns is dropped.
    pub fn finish(&self, outcome: DetachedOutcome) -> bool {
        self.send(LiveEffect::Complete(Box::new(outcome)))
    }

    /// The run finished with these outputs.
    pub fn complete(&self, outputs: ValueMap) -> bool {
        self.finish(DetachedOutcome::done(outputs))
    }

    /// The run failed (`ctx.display` and `ctx.stream` first, if the task
    /// showed anything before it raised).
    pub fn fail(&self, error: &KernelError) -> bool {
        self.finish(DetachedOutcome::failed(error))
    }
}

/// The `ComputeContext` a kernel gets: everything it may touch from any
/// thread.  Effects are buffered and applied by the engine when the
/// computation is finished, on the engine's thread, or forwarded through
/// `live` mid-compute when attached via [`Context::with_live`].
#[derive(Debug, Default)]
pub struct Context {
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) displays: Vec<(String, Value)>,
    pub(crate) streams: Vec<(String, Value)>,
    pub(crate) progress: Option<i32>,
    pub(crate) output_names: Vec<String>,
    pub(crate) wired_inputs: Vec<String>,
    pub(crate) live: Option<(crate::engine::NodeId, u64, std::sync::mpsc::Sender<LiveFrame>)>,
}

impl Context {
    pub fn new(cancel: Arc<AtomicBool>, output_names: Vec<String>) -> Self {
        Context { cancel, output_names, ..Default::default() }
    }
    /// Record which input ports delivered a value from a wire (rather than
    /// falling back to a backing control).
    pub fn with_wired_inputs(mut self, wired: Vec<String>) -> Self {
        self.wired_inputs = wired;
        self
    }
    /// Whether input port *name* received its value from a wire (or host
    /// override) instead of a backing control on the node.
    pub fn is_input_wired(&self, name: &str) -> bool {
        self.wired_inputs.iter().any(|w| w == name)
    }
    /// Attach a non-blocking live sink for mid-compute `display`, `stream`,
    /// and `progress` updates tagged with `(node, run_gen)`.
    pub fn with_live(
        mut self,
        node: crate::engine::NodeId,
        run_gen: u64,
        tx: std::sync::mpsc::Sender<LiveFrame>,
    ) -> Self {
        self.live = Some((node, run_gen, tx));
        self
    }
    fn send_live(&self, effect: LiveEffect) -> Result<(), LiveEffect> {
        let Some((node, run_gen, tx)) = &self.live else {
            return Err(effect);
        };
        tx.send(LiveFrame { node: *node, run_gen: *run_gen, effect }).map_err(|err| err.0.effect)
    }
    /// A cloneable handle tagged `(node, run_gen)` for the task a kernel
    /// starts instead of computing in line (`KernelOutput::Detached`): the
    /// task keeps sending displays, progress, streams and finally the run's
    /// ending after `compute` returned. `None` when no live sink is
    /// attached, so the kernel computes in line instead.
    pub fn live_handle(&self) -> Option<LiveHandle> {
        let (node, run_gen, tx) = self.live.as_ref()?;
        Some(LiveHandle::new(*node, *run_gen, tx.clone()))
    }
    /// Show *value* on the display control *name* (`ctx.display`).
    pub fn display(&mut self, name: &str, value: impl Into<Value>) {
        let effect = LiveEffect::Display { name: name.to_string(), value: value.into() };
        if let Err(LiveEffect::Display { name, value }) = self.send_live(effect) {
            self.displays.push((name, value));
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn stream(&mut self, port: &str, value: Value) {
        let effect = LiveEffect::Stream { port: port.to_string(), value };
        if let Err(LiveEffect::Stream { port, value }) = self.send_live(effect) {
            self.streams.push((port, value));
        }
    }
    pub fn progress(&mut self, percent: i32) {
        let effect = LiveEffect::Progress { percent };
        if let Err(LiveEffect::Progress { percent }) = self.send_live(effect) {
            self.progress = Some(percent);
        }
    }
    pub fn output_names(&self) -> &[String] {
        &self.output_names
    }
    /// The displays buffered so far (`(control, value)`, in order): what a
    /// test of a kernel reads its status texts from.
    pub fn displays(&self) -> &[(String, Value)] {
        &self.displays
    }
    /// The cancellation flag, for a kernel that hands it to helpers.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
}

/// A node's logic.
pub trait Kernel: Send {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError>;

    /// Extra state saved as `logic_state` (`NodeDef.get_state`).
    fn get_state(&self) -> Value {
        Value::None
    }
    fn set_state(&mut self, _state: &Value) {}

    /// Take over *previous*, the state a node's old kernel held, when a
    /// reload gives the node this kernel (P4). A kernel whose state has a
    /// version migrates it here; an error keeps the old kernel. The
    /// default is [`Kernel::set_state`].
    fn adopt(&mut self, previous: &Value) -> Result<(), KernelError> {
        self.set_state(previous);
        Ok(())
    }

    /// Stop the detached run `token` the kernel started
    /// ([`KernelOutput::Detached`]): what disabling, deleting or explicitly
    /// stopping the node calls. The default does nothing: a kernel whose run
    /// cannot be stopped lets it end, and the engine drops its ending (the
    /// node no longer owns that `run_gen`).
    fn cancel_detached(&mut self, _token: &str) {}

    /// Whether a reload of its kind's plugin component swaps this kernel
    /// (P4): true for a component's kernel. A node of the same class name
    /// computed some other way (a Python node that runs the plugin kernel
    /// itself, P9) keeps its own kernel.
    fn reloads(&self) -> bool {
        false
    }

    /// The node this kernel belongs to now has document uid *uid*: called
    /// when the kernel joins a node, and again when the node's uid is set
    /// (a load, an undo). The default ignores it.
    fn placed(&mut self, _uid: &str) {}

    /// The node this kernel belongs to has *title*: called when the kernel
    /// joins a node and when the title changes. Display text only: it is
    /// never part of a cache key, saved state or dirty flag. The default
    /// ignores it.
    fn titled(&mut self, _title: &str) {}

    /// The node's main-thread half, if it has one: button handlers and
    /// the after-run hook. Asked once, when the kernel joins a node; the
    /// handle stays with the node while a job holds the kernel, so a
    /// button works while the node computes (a countdown's Pause).
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        None
    }
}

/// What a hook asked of the node, in order (`NodeUI`'s calls). Applied by
/// the engine once the hook returns, on the engine's thread.
#[derive(Clone, Debug, PartialEq)]
pub enum UiEffect {
    /// `ui.execute()`: run the node now (manual nodes too).
    Execute,
    /// `ui.display(name, value)`.
    Display(String, Value),
    /// `ui.set(name, value)`: a programmatic edit of a control.
    Set(String, Value),
    /// `ui.set_enabled(name, enabled)`.
    Enabled(String, bool),
    /// `ui.set_label(name, text)`: an action's text.
    Label(String, String),
    /// `ui.set_busy(busy)`: the activity indicator.
    Busy(bool),
    /// `ui.pulse(port, payload)`: fire output `port`'s pulse at the nodes
    /// wired to it (`BaseControlNode.pulse`). A node wired to it whose
    /// [`Hooks::wants_pulse`] is true reads the payload in its
    /// [`Hooks::on_pulse`]; any other node takes the default handling.
    Pulse(String, Value),
    /// `ui.stream(port, value)`: a live chunk on output `port`, forwarded
    /// to the nodes wired to it whose [`Hooks::wants_stream`] is true, and
    /// kept on the node for its host ([`Context::stream`] does the same
    /// mid-compute).
    Stream(String, Value),
}

/// The `NodeUI` a hook gets: what the node shows when the hook starts,
/// and a record of what the hook asks. It never touches the engine, so a
/// hook may run while the engine is locked (inside `finish`) or while a
/// job holds the kernel.
#[derive(Clone, Debug, Default)]
pub struct Ui {
    params: ValueMap,
    cached: ValueMap,
    effects: Vec<UiEffect>,
}

impl Ui {
    /// Over the node's control values (`get`) and output cache (`cached`).
    pub fn new(params: ValueMap, cached: ValueMap) -> Self {
        Ui { params, cached, effects: Vec::new() }
    }
    /// A control's value, including what the hook has set so far.
    pub fn get(&self, name: &str) -> Value {
        for effect in self.effects.iter().rev() {
            match effect {
                UiEffect::Set(n, v) if n == name => return v.clone(),
                UiEffect::Label(n, t) if n == name => return Value::str(t),
                _ => {}
            }
        }
        self.params.get(name).cloned().unwrap_or_default()
    }
    /// The last computed value of an output.
    pub fn cached(&self, port: &str) -> Value {
        self.cached.get(port).cloned().unwrap_or_default()
    }
    pub fn execute(&mut self) {
        self.effects.push(UiEffect::Execute);
    }
    pub fn display(&mut self, name: &str, value: Value) {
        self.effects.push(UiEffect::Display(name.into(), value));
    }
    pub fn set(&mut self, name: &str, value: Value) {
        self.effects.push(UiEffect::Set(name.into(), value));
    }
    pub fn set_enabled(&mut self, name: &str, enabled: bool) {
        self.effects.push(UiEffect::Enabled(name.into(), enabled));
    }
    pub fn set_label(&mut self, name: &str, text: &str) {
        self.effects.push(UiEffect::Label(name.into(), text.into()));
    }
    pub fn set_busy(&mut self, busy: bool) {
        self.effects.push(UiEffect::Busy(busy));
    }
    pub fn pulse(&mut self, port: &str, payload: Value) {
        self.effects.push(UiEffect::Pulse(port.into(), payload));
    }
    pub fn stream(&mut self, port: &str, value: Value) {
        self.effects.push(UiEffect::Stream(port.into(), value));
    }
    pub fn effects(&self) -> &[UiEffect] {
        &self.effects
    }
    pub fn into_effects(self) -> Vec<UiEffect> {
        self.effects
    }
}

/// A node's main-thread hooks (`NodeDef`'s `on_click` handlers and
/// `on_finished`), hosted by the engine (C2). Shared, so it can run while
/// a job holds the kernel; a hook that shares state with `compute` keeps
/// it behind its own lock (a Python definition's `self`).
pub trait Hooks: Send + Sync {
    /// The action `name` was pressed.
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError>;

    /// After a successful evaluation. Runs only if [`Hooks::wants_finished`].
    fn on_finished(&self, _ui: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }

    /// Whether [`Hooks::on_finished`] does anything (saves building a
    /// [`Ui`] after every evaluation of a node that has none).
    fn wants_finished(&self) -> bool {
        false
    }

    /// Whether [`Hooks::on_pulse`] handles incoming exec pulses on this node:
    /// an exec wire arrives, the hook decides whether that runs the node
    /// (`ui.execute()`) instead of the default -- a manual node runs, any
    /// other is only marked dirty.
    fn wants_pulse(&self) -> bool {
        false
    }

    /// An exec pulse arrived on input port `port` with `payload` (the value
    /// the upstream node's `ui.pulse` carried). Runs when a node wired here
    /// pulses, if [`Hooks::wants_pulse`]; what it asks of `ui` is applied as
    /// a button's is, so a *stop* or *clear* pulse need not start a run and
    /// a message pulse may (`ui.execute()`).
    fn on_pulse(&self, _port: &str, _payload: &Value, _ui: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }

    /// Whether [`Hooks::on_stream`] reads live stream chunks from the nodes
    /// wired into this one (a chat display, a hook monitor: `SILK_RUST_PLAN`
    /// §17.2). A node without it keeps the default: the upstream's chunks
    /// land in its own stream list and nowhere else.
    fn wants_stream(&self) -> bool {
        false
    }

    /// A live stream chunk arrived on input port `port` while the node
    /// upstream is still computing: what [`Hooks::on_stream`] shows
    /// (`ui.display`) reaches the host mid-run, as the upstream's own
    /// displays do.
    fn on_stream(&self, _port: &str, _value: &Value, _ui: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }

    /// A dynamic node's facts (`NodeDef.facts`): what its shape depends on,
    /// from the effective values of its structure keys (an unconnected
    /// key's control value, a connected one's last gathered upstream
    /// value). Small and JSON-able: they are saved with the node and
    /// compared on every check, and only a change reshapes the node.
    fn facts(&self, _values: &ValueMap) -> Result<Value, KernelError> {
        Err(KernelError::new("the node has no dynamic shape"))
    }

    /// The node's whole shape for `facts` (`NodeDef.structure` spliced into
    /// the static declaration). A pure function of the facts. An error
    /// keeps the node as it is.
    fn shape(&self, _facts: &Value) -> Result<Shape, KernelError> {
        Err(KernelError::new("the node has no dynamic shape"))
    }
}

/// A kernel from a plain function: handy for tests and small nodes.
pub struct FnKernel<F>(pub F);

impl<F> Kernel for FnKernel<F>
where
    F: FnMut(&ValueMap, &mut Context) -> Result<KernelOutput, KernelError> + Send,
{
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        (self.0)(inputs, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_spells_and_reads_back_as_v6_saved_it() {
        assert_eq!(NodeState::Error.name(), "ERROR");
        assert_eq!(NodeState::Passthrough.name(), "PASSTHROUGH");
        // A `.weave` file may have saved any case, and V6 upper-cased it.
        assert_eq!(NodeState::parse("disabled"), Some(NodeState::Disabled));
        assert_eq!(NodeState::parse("Computing"), Some(NodeState::Computing));
        assert_eq!(NodeState::parse("NOT_A_STATE"), None);
    }
}

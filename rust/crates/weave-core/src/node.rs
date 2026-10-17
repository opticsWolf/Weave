//! What a node is to the engine: a declaration plus a kernel.
//!
//! * [`NodeSpec`] -- ports and parameters, the declarative half.  It is
//!   the Rust form of a `weave.spec.NodeDef`'s static layout: the Python
//!   bindings build one from a definition, and native kernels ship one.
//! * [`Kernel`] -- `compute(inputs, ctx)`, the logic half.  Native
//!   kernels implement it in Rust; the bindings implement it by calling
//!   a Python object's `compute`.
//!
//! A kernel is `Send`: the engine may move it to a worker thread for one
//! computation and back (see `Engine::prepare` / `Job::run`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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
}

impl Role {
    pub fn parse(name: &str) -> Option<Role> {
        Some(match name.to_ascii_uppercase().as_str() {
            "BIDIRECTIONAL" => Role::Bidirectional,
            "INPUT" => Role::Input,
            "INTERNAL" => Role::Internal,
            "DISPLAY" => Role::Display,
            "OUTPUT" => Role::Output,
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
        }
    }

    /// Whether the parameter stands in for an unconnected input port.
    pub fn backs_input(self) -> bool {
        matches!(self, Role::Bidirectional | Role::Input)
    }
}

/// `weave.engine.enums.NodeState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeState {
    Normal,
    Passthrough,
    Disabled,
    Computing,
    Error,
}

impl NodeState {
    pub fn parse(name: &str) -> Option<NodeState> {
        Some(match name.to_ascii_uppercase().as_str() {
            "NORMAL" => NodeState::Normal,
            "PASSTHROUGH" => NodeState::Passthrough,
            "DISABLED" => NodeState::Disabled,
            "COMPUTING" => NodeState::Computing,
            "ERROR" => NodeState::Error,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            NodeState::Normal => "NORMAL",
            NodeState::Passthrough => "PASSTHROUGH",
            NodeState::Disabled => "DISABLED",
            NodeState::Computing => "COMPUTING",
            NodeState::Error => "ERROR",
        }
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
}

/// A node's declaration: the static layout of a `NodeDef`.
#[derive(Clone, Debug, Default)]
pub struct NodeSpec {
    /// Class name saved in graph files (`"PythonArithmeticNode"`).
    pub class_name: String,
    pub title: String,
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
    pub params: Vec<ParamSpec>,
    /// Runs only when triggered (`Execution.MANUAL` / `THREADED_MANUAL`).
    pub manual: bool,
}

impl NodeSpec {
    pub fn new(class_name: &str) -> Self {
        NodeSpec { class_name: class_name.into(), title: class_name.into(), ..Default::default() }
    }
    pub fn input(mut self, name: &str, datatype: &str) -> Self {
        self.inputs.push(PortSpec { name: name.into(), datatype: datatype.into() });
        self
    }
    pub fn output(mut self, name: &str, datatype: &str) -> Self {
        self.outputs.push(PortSpec { name: name.into(), datatype: datatype.into() });
        self
    }
    pub fn param(mut self, name: &str, role: Role, default: impl Into<Value>) -> Self {
        let persist = !matches!(role, Role::Display);
        self.params.push(ParamSpec { name: name.into(), role, default: default.into(), persist });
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
}

/// A failed computation: the message and, if the kernel has one, a
/// traceback (the Python bindings fill it from the exception).
#[derive(Clone, Debug)]
pub struct KernelError {
    pub message: String,
    pub traceback: Option<String>,
    /// The host's error object (a Python exception), handed back as is.
    pub payload: Option<Value>,
}

impl KernelError {
    pub fn new(message: impl Into<String>) -> Self {
        KernelError { message: message.into(), traceback: None, payload: None }
    }
}

impl std::fmt::Display for KernelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The `ComputeContext` a kernel gets: everything it may touch from any
/// thread.  Effects are buffered and applied by the engine when the
/// computation is finished, on the engine's thread.
#[derive(Debug, Default)]
pub struct Context {
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) displays: Vec<(String, Value)>,
    pub(crate) streams: Vec<(String, Value)>,
    pub(crate) progress: Option<i32>,
    pub(crate) output_names: Vec<String>,
}

impl Context {
    pub fn new(cancel: Arc<AtomicBool>, output_names: Vec<String>) -> Self {
        Context { cancel, output_names, ..Default::default() }
    }
    /// Show *value* on the display control *name* (`ctx.display`).
    pub fn display(&mut self, name: &str, value: impl Into<Value>) {
        self.displays.push((name.to_string(), value.into()));
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn stream(&mut self, port: &str, value: Value) {
        self.streams.push((port.to_string(), value));
    }
    pub fn progress(&mut self, percent: i32) {
        self.progress = Some(percent);
    }
    pub fn output_names(&self) -> &[String] {
        &self.output_names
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

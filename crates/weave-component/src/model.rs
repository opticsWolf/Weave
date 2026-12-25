// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What a view is once read: its parts, values, conditions and drawings.

use std::collections::BTreeMap;

use serde_json::Value as J;

use crate::points::PointList;

/// What is wrong with a view.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// The linter's rule (`WL131` to `WL137`).
    pub rule: &'static str,
    /// The view cannot be used: the node shows its ordinary rows.
    pub fatal: bool,
    /// Where in the view, `root.column[1].slider`.
    pub path: String,
    pub message: String,
}

/// A value a view names.
#[derive(Clone, Debug, PartialEq)]
pub enum Ref {
    /// A control of the node, or a display when it has the name.
    Control(String),
    /// A display of the node (`display:level`).
    Display(String),
    /// View state (`ui:tab`).
    Ui(String),
    /// A named value of the view (`let:ax`), by its place in [`View::lets`].
    Let(usize),
    /// A member of the current item inside `each` (`item:x`, `item:0` in a
    /// list; empty: the item).
    Item(String),
}

/// A number: written, named, or worked out from others.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(f64),
    Ref(Ref),
    Add(Vec<Expr>),
    Mul(Vec<Expr>),
    Sub(Box<(Expr, Expr)>),
    Div(Box<(Expr, Expr)>),
    Min(Vec<Expr>),
    Max(Vec<Expr>),
    /// Scaled from one range to another and kept inside the second.
    Map {
        v: Box<Expr>,
        from: (f64, f64),
        to: (f64, f64),
        log: bool,
    },
}

/// Whether something is shown, or can be used.
#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    Test(Ref, Test),
    All(Vec<Cond>),
    Any(Vec<Cond>),
    Not(Box<Cond>),
}

/// What a condition asks of a value.
#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    Is(J),
    In(Vec<J>),
    Above(f64),
    Below(f64),
}

/// Text with values in it: `"{low:.1} dB"`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Text(pub Vec<Seg>);

/// One piece of a [`Text`].
#[derive(Clone, Debug, PartialEq)]
pub enum Seg {
    Lit(String),
    /// A value, with that many decimals when given.
    Value(Ref, Option<usize>),
}

/// When a dragged value goes to the node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Commit {
    /// While it is dragged.
    #[default]
    Live,
    /// Once, when it is let go: for a node that is slow to compute.
    Release,
}

/// Where a part sits across its container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// The colour of a tag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

/// How a bound control is edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Slider,
    Dial,
    Number,
    CheckBox,
    Switch,
    Choice,
    Segmented,
    Text,
}

/// One part of a view.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub kind: PartKind,
    /// Its place in the view, for ids that stay the same (`0`, `1`, ...).
    pub id: usize,
    /// Its share of a row's free width.
    pub grow: f64,
    pub align: Align,
    pub when: Option<Cond>,
    pub enabled: Option<Cond>,
    pub tooltip: Option<String>,
    pub commit: Commit,
}

/// What a part is.
#[derive(Clone, Debug, PartialEq)]
pub enum PartKind {
    Column(Vec<Part>),
    Row(Vec<Part>),
    Group {
        title: Text,
        children: Vec<Part>,
    },
    Section {
        title: Text,
        open: String,
        children: Vec<Part>,
    },
    Tabs {
        bind: String,
        pages: Vec<(Text, Vec<Part>)>,
    },
    Label(Text),
    Value(Text),
    Icon(String),
    Tag {
        text: Text,
        tone: Tone,
    },
    Progress {
        value: Expr,
        from: (f64, f64),
        ring: bool,
    },
    Separator,
    Edit {
        edit: Edit,
        bind: String,
    },
    Button {
        press: String,
    },
    /// An ordinary control, drawn as its own row.
    Field(String),
    Draw(Box<Drawing>),
}

/// How a drawing fills a place wider than it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    #[default]
    Center,
    StretchX,
}

/// A drawing: its own coordinates, shapes, and places to grab.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawing {
    pub size: (f64, f64),
    pub fit: Fit,
    pub label: String,
    pub shapes: Vec<Shape>,
    pub handles: Vec<Handle>,
    /// The display whose shapes are drawn over the view's own.
    pub scene: Option<String>,
}

/// A theme colour, by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    Accent,
    Text,
    Muted,
    Surface,
    Border,
    Success,
    Warning,
    Danger,
    /// One of the theme's eight wire colours, from 0.
    Series(usize),
}

/// How a shape is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub stroke: Option<Colour>,
    pub fill: Option<Colour>,
    pub width: f64,
    pub dash: Vec<f64>,
    pub opacity: f64,
    pub when: Option<Cond>,
}

/// One shape of a drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    pub style: Style,
}

/// A point of a drawing.
pub type At = (Expr, Expr);

/// Where a line's points come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Points {
    List(Vec<At>),
    /// One point for each item of a list.
    Each {
        list: Ref,
        at: Box<At>,
    },
    /// Numbers, or `[x, y]` pairs, of a display or list control, laid from
    /// the first to the second value of each axis.
    Data {
        data: Ref,
        x: (f64, f64),
        y: (f64, f64),
        range: Option<(f64, f64)>,
    },
}

/// What a shape is.
#[derive(Clone, Debug, PartialEq)]
pub enum ShapeKind {
    Line { from: At, to: At },
    Polyline { points: Points, closed: bool },
    Area { points: Points, base: Expr },
    Rect { at: At, size: At, radius: f64 },
    Ellipse { center: At, radius: At },
    Arc { center: At, radius: Expr, start: Expr, sweep: Expr },
    Text { at: At, text: Text, anchor: Align, size: f64 },
    Icon { at: At, name: String, size: f64 },
    Grid { x: f64, y: f64 },
    Each { list: Ref, shapes: Vec<Shape> },
}

/// How a handle is marked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    Dot,
    Square,
    Diamond,
}

/// The place a handle without a mark is grabbed at.
#[derive(Clone, Debug, PartialEq)]
pub enum Region {
    Rect { at: At, size: At },
    Ellipse { center: At, radius: At },
    Points(Vec<At>),
}

/// A place in a drawing a person can drag or click.
#[derive(Clone, Debug, PartialEq)]
pub struct Handle {
    pub id: String,
    pub at: At,
    pub mark: Mark,
    pub region: Option<Region>,
    pub label: String,
    pub drag: Drag,
    /// It is many: one for each row of a table, which it changes.
    pub points: Option<PointList>,
    pub on_click: Option<Choose>,
    pub commit: Commit,
    pub when: Option<Cond>,
}

/// What a drag changes, sideways and up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drag {
    pub x: Option<Axis>,
    pub y: Option<Axis>,
}

/// One control a drag changes: by `per.1` for every `per.0` moved.
#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    pub bind: String,
    pub per: (f64, f64),
}

/// What a click does: values set first, then a button pressed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choose {
    pub set: Vec<(String, J)>,
    pub press: Option<String>,
}

/// How a view uses a control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UseKind {
    /// Shown, or used in a value or condition.
    Read,
    /// Edited as a number.
    Number,
    /// Edited as on or off.
    Bool,
    /// Edited as one of its options.
    Choice,
    /// Edited as text.
    Text,
    /// Edited as the points of a graph.
    Points,
    /// Set by a click.
    Set,
    /// Pressed.
    Press,
    /// Drawn as its own row.
    Field,
}

/// One use of a control, for the check against the node's controls.
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub name: String,
    pub kind: UseKind,
    /// It draws a box with a cursor: two for one control would share it.
    pub typed: bool,
    pub path: String,
}

/// A view that was read without a fatal problem.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub root: Part,
    /// Named values, each using only ones before it.
    pub lets: Vec<(String, Expr)>,
    /// View state and what it starts as.
    pub ui: BTreeMap<String, J>,
    /// The least width, in logical pixels; 0 takes what the parts need.
    pub min_width: f64,
    pub uses: Vec<Use>,
}

impl Part {
    /// The parts inside this one: a closed section's and every page's too.
    pub fn children(&self) -> Vec<&Part> {
        match &self.kind {
            PartKind::Column(c) | PartKind::Row(c) => c.iter().collect(),
            PartKind::Group { children, .. } | PartKind::Section { children, .. } => {
                children.iter().collect()
            }
            PartKind::Tabs { pages, .. } => pages.iter().flat_map(|(_, c)| c).collect(),
            _ => Vec::new(),
        }
    }
}

impl View {
    /// Whether the view shows control *name* in a way a person can change it.
    pub fn edits(&self, name: &str) -> bool {
        self.uses.iter().any(|u| u.name == name && !matches!(u.kind, UseKind::Read))
    }
}

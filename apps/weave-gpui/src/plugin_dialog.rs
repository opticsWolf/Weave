// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Plugins dialog, opened from the canvas's right-click menu. It has two
//! tabs:
//!
//! - **Installed**: every plugin on disk, whether it runs, the nodes it adds,
//!   why Weave refused it if it did, and what it wants to be allowed. A person
//!   allows, loads, reloads or unloads each one here;
//! - **Catalog**: the plugins Weave can download, with Install or Update.
//!
//! Allowing a plugin is a person's act at this window, which is why it goes
//! through [`Client::plugins_load_set`] and not through the control API: that
//! API never grants a capability, whoever calls it (an agent may).
//!
//! The dialog is its own entity, as the Configure Group dialog is: it draws a
//! [`PluginSnapshot`] and tells the window what to do with a
//! [`PluginDialogAction`]. The window does the work, then hands it a new
//! snapshot. On a window connected to another Weave (`--connect`) the dialog
//! lists what that Weave loaded, and says that its plugins are managed there.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window, div,
    prelude::*, px,
};
use lace_widgets::controls::{Alert, TabBar, TabWidget, Tag, Tone};
use serde_json::{Value as J, json};
use weave_view::{CanvasView, Client as _};

use crate::{SharedClient, WeaveWindow, sel};

/// The dialog's tabs, in their order.
pub const PLUGIN_TABS: [&str; 2] = ["Installed", "Catalog"];
/// The Catalog tab.
pub const CATALOG_TAB: usize = 1;
/// A plugin's logo in its row, in px.
const MARK: u32 = 36;
/// The key context the dialog's bindings live in.
pub const PLUGIN_DIALOG_CONTEXT: &str = "WeavePluginDialog";
/// How many kinds of problem one plugin's row spells out.
const PROBLEMS_SHOWN: usize = 4;
/// Long enough for a frame to draw what is about to happen before the window
/// starts a plugin, which it waits for.
const DRAW_FIRST: Duration = Duration::from_millis(40);

gpui_kit::actions!(weave_plugin_dialog, [DismissPluginDialog]);

/// Bind the dialog's keys: Escape closes it.
pub fn bind_plugin_dialog_keys(cx: &mut App) {
    cx.bind_keys([crate::key_binding(cx, "escape", DismissPluginDialog, PLUGIN_DIALOG_CONTEXT)]);
}

/// What the window does for the dialog. The dialog emits all but `Open`.
#[derive(Clone, Debug, PartialEq)]
pub enum PluginDialogAction {
    Open,
    /// Look at the plugin folders again.
    Rescan,
    /// Load a plugin already allowed, and what it requires.
    Load(String),
    /// The person's yes to what this plugin asks for; then load it.
    Allow(String),
    /// Take up the changed builds of a loaded plugin.
    Reload {
        id: String,
        components: Vec<String>,
    },
    Unload(String),
    /// Download a catalog plugin (over the version installed, if any), then
    /// load it.
    Install(String),
    Close,
}

/// How a plugin stands.
#[derive(Clone, Debug, PartialEq)]
pub enum PluginState {
    Loaded,
    /// It wants something nobody has allowed yet.
    NeedsOk,
    /// Nothing is wrong with it, but these plugins it requires do not run.
    WaitsFor(Vec<String>),
    Refused,
    /// On disk, not loaded.
    Off,
}

/// One kind of problem, however often the plugin has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub error: bool,
    /// The rule broken, in words.
    pub about: String,
    pub count: usize,
    /// The first occurrence.
    pub example: String,
    pub fix: Option<String>,
}

/// One installed plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginEntry {
    pub id: String,
    pub title: String,
    pub version: String,
    pub description: String,
    pub state: PluginState,
    /// The names of its nodes, as the palette shows them.
    pub nodes: Vec<String>,
    /// What it asks to be allowed and nobody has allowed yet.
    pub waits: Vec<String>,
    pub problems: Vec<Problem>,
    /// Components whose build on disk is newer than the one running.
    pub changed: Vec<String>,
    /// Plugins it requires that are not on disk and that the catalog has.
    pub missing: Vec<String>,
}

/// One plugin the catalog lists.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogEntry {
    pub id: String,
    pub version: String,
    pub installed: Option<String>,
    /// The catalog's version is newer than the one installed.
    pub newer: bool,
    /// It runs on this Weave and this machine.
    pub available: bool,
    pub requires: Vec<String>,
}

/// What the dialog draws, and all it reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginSnapshot {
    pub plugins: Vec<PluginEntry>,
    pub catalog: Vec<CatalogEntry>,
    /// Why the plugins cannot be managed from this window, if they cannot.
    pub elsewhere: Option<String>,
}

/// `opticswolf/craie` as a person reads it: "Craie".
pub fn short_name(id: &str) -> String {
    let short = id.rsplit('/').next().unwrap_or(id);
    let mut letters = short.chars();
    letters.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + letters.as_str())
}

fn strings(value: &J) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()
}

fn text(value: &J) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// *findings* by rule, errors first, in the order the rules first appear. The
/// host's advice to run a command line goes: the dialog has a button for it.
fn problems(findings: &J, skip: &[&str]) -> Vec<Problem> {
    let mut order: Vec<String> = Vec::new();
    let mut by_rule: BTreeMap<String, Problem> = BTreeMap::new();
    for f in findings.as_array().into_iter().flatten() {
        let (rule, severity) = (text(&f["rule"]), text(&f["severity"]));
        if severity == "info" || skip.contains(&rule.as_str()) {
            continue;
        }
        by_rule.entry(rule.clone()).and_modify(|p| p.count += 1).or_insert_with(|| {
            order.push(rule.clone());
            let message = text(&f["message"]);
            let example = message.split(" Run weave-control ").next().unwrap_or_default();
            Problem {
                error: severity == "error",
                about: f["about"].as_str().unwrap_or(&rule).to_string(),
                count: 1,
                example: example.to_string(),
                fix: f["fix"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
            }
        });
    }
    let mut out: Vec<Problem> = order.iter().filter_map(|rule| by_rule.remove(rule)).collect();
    out.sort_by_key(|p| !p.error);
    out
}

impl PluginSnapshot {
    /// The plugins behind *canvas*, as they are now.
    pub fn of(canvas: &mut CanvasView<SharedClient>) -> Self {
        let mut client = canvas.client.clone();
        let label = |kind: &String| {
            let bare = kind.rsplit(':').next().unwrap_or(kind);
            weave_view::kind_label(bare, canvas.kinds.get(bare))
        };
        match client.plugins_overview() {
            Ok(overview) => Self::from_overview(&overview, label),
            Err(why) => match client.call("plugins.list", json!({})) {
                Ok(list) => Self::from_list(&list, label),
                Err(_) => PluginSnapshot { elsewhere: Some(why.message), ..Default::default() },
            },
        }
    }

    /// From the window's own plugin host ([`Client::plugins_overview`]).
    ///
    /// [`Client::plugins_overview`]: weave_view::Client::plugins_overview
    pub fn from_overview(overview: &J, label: impl Fn(&String) -> String) -> Self {
        let sets: Vec<&J> = overview["sets"].as_array().into_iter().flatten().collect();
        let catalog: Vec<CatalogEntry> = overview["catalog"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| CatalogEntry {
                id: text(&r["id"]),
                version: text(&r["version"]),
                installed: r["installed"].as_str().map(str::to_string),
                newer: r["newer"].as_bool().unwrap_or(false),
                available: r["available"].as_bool().unwrap_or(false),
                requires: strings(&r["requires"]),
            })
            .collect();
        // A set may require another by its short id.
        let same = |id: &str, full: &str| id == full || full.rsplit('/').next() == Some(id);
        let plugins = sets
            .iter()
            .map(|s| {
                let waits = strings(&s["waits"]);
                // Its permissions have a box of their own.
                let problems = problems(&s["findings"], &["WL314"]);
                let errors = s["findings"].as_array().into_iter().flatten();
                let errors: Vec<&str> = errors
                    .filter(|f| f["severity"] == "error" && f["rule"] != "WL314")
                    .filter_map(|f| f["rule"].as_str())
                    .collect();
                let requires = strings(&s["requires"]);
                let not_running: Vec<String> = sets
                    .iter()
                    .filter(|o| o["state"] != "loaded")
                    .map(|o| text(&o["id"]))
                    .filter(|full| requires.iter().any(|r| same(r, full)))
                    .collect();
                let missing: Vec<String> = catalog
                    .iter()
                    .filter(|c| c.available && requires.iter().any(|r| same(r, &c.id)))
                    .filter(|c| !sets.iter().any(|o| o["id"] == c.id.as_str()))
                    .map(|c| c.id.clone())
                    .collect();
                let state = if s["state"] == "loaded" {
                    PluginState::Loaded
                } else if !waits.is_empty() && errors.iter().all(|r| *r == "WL306") {
                    PluginState::NeedsOk
                } else if !errors.is_empty()
                    && errors.iter().all(|r| *r == "WL306")
                    && missing.is_empty()
                    && !not_running.is_empty()
                {
                    PluginState::WaitsFor(not_running)
                } else if s["state"] == "refused" && !errors.is_empty() {
                    PluginState::Refused
                } else {
                    PluginState::Off
                };
                let problems = match state {
                    PluginState::WaitsFor(_) | PluginState::NeedsOk => Vec::new(),
                    _ => problems,
                };
                PluginEntry {
                    id: text(&s["id"]),
                    title: text(&s["title"]),
                    version: text(&s["version"]),
                    description: text(&s["description"]),
                    nodes: strings(&s["kinds"]).iter().map(&label).collect(),
                    waits,
                    problems,
                    changed: strings(&s["changed"]),
                    missing,
                    state,
                }
            })
            .collect();
        PluginSnapshot { plugins, catalog, elsewhere: None }
    }

    /// From another Weave's `plugins.list`, which says less.
    pub fn from_list(list: &J, label: impl Fn(&String) -> String) -> Self {
        let entry = |s: &J, state: PluginState| PluginEntry {
            id: text(&s["id"]),
            title: short_name(s["id"].as_str().unwrap_or_default()),
            version: text(&s["version"]),
            description: String::new(),
            nodes: strings(&s["kinds"]).iter().map(&label).collect(),
            waits: Vec::new(),
            problems: problems(&s["findings"], &[]),
            changed: Vec::new(),
            missing: Vec::new(),
            state,
        };
        let loaded = list["sets"].as_array().into_iter().flatten().map(|s| entry(s, PluginState::Loaded));
        let refused =
            list["refused"].as_array().into_iter().flatten().map(|s| entry(s, PluginState::Refused));
        PluginSnapshot {
            plugins: loaded.chain(refused).collect(),
            catalog: Vec::new(),
            elsewhere: Some(
                "These plugins run in the Weave this window is connected to. Allow and install them there."
                    .into(),
            ),
        }
    }

    /// The installed plugins that wait for a person's OK.
    pub fn waiting(&self) -> usize {
        self.plugins.iter().filter(|p| p.state == PluginState::NeedsOk).count()
    }
}

/// The dialog's state while it is open.
pub struct PluginDialog {
    /// The tab shown.
    pub tab: usize,
    pub snapshot: PluginSnapshot,
    /// What the window is doing for the dialog: its buttons wait.
    pub busy: Option<String>,
    /// How the last thing went: whether it worked, and what to say.
    pub notice: Option<(bool, String)>,
    /// The plugins whose nodes are listed by name.
    listed: BTreeSet<String>,
    /// The dialog's focus: its keys act while it holds it.
    focus: FocusHandle,
}

impl EventEmitter<PluginDialogAction> for PluginDialog {}

impl Focusable for PluginDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// What one of the dialog's buttons is.
struct Press {
    id: String,
    label: String,
    primary: bool,
    action: PluginDialogAction,
}

impl PluginDialog {
    pub fn new(snapshot: PluginSnapshot, cx: &mut Context<Self>) -> Self {
        // Nothing installed yet: the catalog is what there is to see.
        let tab = if snapshot.plugins.is_empty() && !snapshot.catalog.is_empty() { CATALOG_TAB } else { 0 };
        PluginDialog {
            tab,
            snapshot,
            busy: None,
            notice: None,
            listed: BTreeSet::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Show tab *i*.
    pub fn set_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        self.tab = i.min(PLUGIN_TABS.len() - 1);
        cx.notify();
    }

    /// List plugin *id*'s nodes by name, or not.
    pub fn toggle_nodes(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.listed.remove(id) {
            self.listed.insert(id.to_string());
        }
        cx.notify();
    }

    fn button(&self, press: Press, cx: &Context<Self>) -> AnyElement {
        let Press { id, label, primary, action } = press;
        let handle = cx.entity().downgrade();
        let b = crate::lace_button(id.clone(), &label).disabled(self.busy.is_some());
        let b = if primary { b.default_button() } else { b };
        div()
            .debug_selector(sel(id))
            .child(b.on_click(move |_, cx| {
                let _ = handle.update(cx, |_, cx| cx.emit(action.clone()));
            }))
            .into_any_element()
    }

    /// Plugin *id*'s logo; for one Weave has none of, a plug.
    fn mark(id: &str, cx: &App) -> gpui_kit::Div {
        let mark = crate::icons::plugin_mark(id, cx.theme().mode.is_dark(), MARK);
        let side = px(MARK as f32);
        let muted = cx.theme().muted_foreground;
        let mark = match mark {
            Some(m) => Some(gpui_kit::img(m).size(side).into_any_element()),
            None => lace_widgets::icons::named("plug-connected", cx).map(|icon| icon(muted)),
        };
        div()
            .flex_none()
            .size(side)
            .flex()
            .items_center()
            .justify_center()
            .debug_selector(sel(format!("plugin-mark:{id}")))
            .children(mark)
    }

    /// A plugin's logo, name, version and how it stands.
    fn title_line(
        id: &str,
        title: &str,
        version: &str,
        tag: Option<(Tone, String)>,
        cx: &App,
    ) -> gpui_kit::Div {
        let muted = cx.theme().muted_foreground;
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(Self::mark(id, cx))
            .child(div().font_weight(gpui_kit::FontWeight::BOLD).child(SharedString::from(title.to_string())))
            .child(div().text_sm().text_color(muted).child(SharedString::from(version.to_string())))
            .children(tag.map(|(tone, label)| Tag::new(label).tone(tone).pill()))
            .child(div().flex_1())
    }

    /// One installed plugin: who it is, how it stands and what to do about it.
    fn plugin_row(&self, p: &PluginEntry, cx: &Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let tag = match &p.state {
            PluginState::Loaded => (Tone::Success, "Running".to_string()),
            PluginState::NeedsOk => (Tone::Warning, "Needs your OK".into()),
            PluginState::WaitsFor(_) => (Tone::Warning, "Waiting".into()),
            PluginState::Refused => (Tone::Danger, "Refused".into()),
            PluginState::Off => (Tone::Neutral, "Not loaded".into()),
        };
        let own = self.snapshot.elsewhere.is_none();
        let mut head = Self::title_line(&p.id, &p.title, &p.version, Some(tag), cx);
        let press = |what: &str, label: &str, action| Press {
            id: format!("plugin:{}:{what}", p.id),
            label: label.to_string(),
            primary: false,
            action,
        };
        if own {
            match p.state {
                PluginState::Loaded => {
                    if !p.changed.is_empty() {
                        let action =
                            PluginDialogAction::Reload { id: p.id.clone(), components: p.changed.clone() };
                        head = head.child(self.button(press("reload", "Reload", action), cx));
                    }
                    let action = PluginDialogAction::Unload(p.id.clone());
                    head = head.child(self.button(press("unload", "Unload", action), cx));
                }
                PluginState::Off if p.waits.is_empty() => {
                    let action = PluginDialogAction::Load(p.id.clone());
                    head = head.child(self.button(press("load", "Load", action), cx));
                }
                PluginState::Refused | PluginState::WaitsFor(_) => {
                    let action = PluginDialogAction::Load(p.id.clone());
                    head = head.child(self.button(press("load", "Try again", action), cx));
                }
                _ => {}
            }
        }
        let mut col = div()
            .flex()
            .flex_col()
            .gap_2()
            .py_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .debug_selector(sel(format!("plugin:{}", p.id)))
            .child(head);
        if !p.description.is_empty() {
            col = col.child(note(p.description.clone(), muted));
        }
        col = col.children(self.nodes_line(p, cx));
        if !p.changed.is_empty() {
            col = col.child(note("Its files changed since it was loaded.".into(), muted));
        }
        if let PluginState::WaitsFor(others) = &p.state {
            let names: Vec<String> = others.iter().map(|id| short_name(id)).collect();
            col = col.child(note(
                format!("It uses {}, which must run first. It loads by itself then.", names.join(", ")),
                muted,
            ));
        }
        if own && !p.waits.is_empty() && p.state != PluginState::Loaded {
            col = col.child(self.permissions(p, cx));
        }
        for id in p.missing.iter().filter(|_| own) {
            let name = short_name(id);
            let install = Press {
                id: format!("plugin:{}:install:{id}", p.id),
                label: format!("Install {name}"),
                primary: false,
                action: PluginDialogAction::Install(id.clone()),
            };
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(note(format!("It uses {name}, which is not installed."), muted))
                    .child(div().flex_1())
                    .child(self.button(install, cx)),
            );
        }
        let more = p.problems.len().saturating_sub(PROBLEMS_SHOWN);
        for problem in p.problems.iter().take(PROBLEMS_SHOWN) {
            col = col.child(problem_box(problem));
        }
        if more > 0 {
            col = col.child(note(format!("… and {more} more kinds of problem."), muted));
        }
        col.into_any_element()
    }

    /// How many nodes it adds, and on request which.
    fn nodes_line(&self, p: &PluginEntry, cx: &Context<Self>) -> Option<AnyElement> {
        let muted = cx.theme().muted_foreground;
        if p.nodes.is_empty() {
            let serves = p.state == PluginState::Loaded;
            return serves.then(|| {
                note("Adds no nodes of its own; other plugins use it.".into(), muted).into_any_element()
            });
        }
        let listed = self.listed.contains(&p.id);
        let count = p.nodes.len();
        let nodes = if count == 1 { "1 node".to_string() } else { format!("{count} nodes") };
        let verb = if p.state == PluginState::Loaded { "Adds" } else { "Would add" };
        let (handle, id) = (cx.entity().downgrade(), p.id.clone());
        let selector = format!("plugin:{}:nodes", p.id);
        let toggle = crate::lace_button(selector.clone(), if listed { "Hide nodes" } else { "Show nodes" })
            .flat()
            .on_click(move |_, cx| {
                let _ = handle.update(cx, |d, cx| d.toggle_nodes(&id, cx));
            });
        let line = div()
            .flex()
            .items_center()
            .gap_2()
            .child(note(format!("{verb} {nodes}."), muted))
            .child(div().debug_selector(sel(selector)).child(toggle));
        let mut names = p.nodes.clone();
        names.sort();
        Some(
            div()
                .flex()
                .flex_col()
                .child(line)
                .when(listed, |d| {
                    d.child(
                        div()
                            .text_sm()
                            .debug_selector(sel(format!("plugin:{}:names", p.id)))
                            .child(SharedString::from(names.join("  ·  "))),
                    )
                })
                .into_any_element(),
        )
    }

    /// What a plugin asks to be allowed, and the person's yes to it.
    fn permissions(&self, p: &PluginEntry, cx: &Context<Self>) -> AnyElement {
        let asks: Vec<String> = p.waits.iter().map(|line| format!("•  {line}")).collect();
        let allow = Press {
            id: format!("plugin:{}:allow", p.id),
            label: "Allow and load".into(),
            primary: true,
            action: PluginDialogAction::Allow(p.id.clone()),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Alert::new(Tone::Warning, asks.join("\n")).title(format!("{} wants to:", p.title)))
            .child(div().flex().child(div().flex_1()).child(self.button(allow, cx)))
            .into_any_element()
    }

    /// The Installed tab.
    fn installed_pane(&self, cx: &Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let mut col = div().flex().flex_col();
        if let Some(why) = &self.snapshot.elsewhere {
            col = col.child(Alert::new(Tone::Info, why.clone()));
        }
        if self.snapshot.plugins.is_empty() {
            col = col.child(note("No plugins installed.".into(), muted));
        }
        for p in &self.snapshot.plugins {
            col = col.child(self.plugin_row(p, cx));
        }
        col.into_any_element()
    }

    /// The Catalog tab.
    fn catalog_pane(&self, cx: &Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let mut col = div().flex().flex_col();
        if self.snapshot.catalog.is_empty() {
            col = col.child(note("No catalog in this window.".into(), muted));
        }
        for c in &self.snapshot.catalog {
            let tag = match (&c.installed, c.newer) {
                (Some(have), true) => Some((Tone::Info, format!("You have {have}"))),
                (Some(_), false) => Some((Tone::Success, "Installed".to_string())),
                (None, _) => None,
            };
            let mut head = Self::title_line(&c.id, &short_name(&c.id), &c.version, tag, cx);
            if c.available && (c.installed.is_none() || c.newer) {
                let install = Press {
                    id: format!("catalog:{}:install", c.id),
                    label: if c.newer { "Update" } else { "Install" }.into(),
                    primary: false,
                    action: PluginDialogAction::Install(c.id.clone()),
                };
                head = head.child(self.button(install, cx));
            }
            let uses: Vec<String> = c.requires.iter().map(|id| short_name(id)).collect();
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .debug_selector(sel(format!("catalog:{}", c.id)))
                    .child(head)
                    .when(!uses.is_empty(), |d| {
                        d.child(note(format!("Uses {}, installed with it.", uses.join(", ")), muted))
                    })
                    .when(!c.available, |d| {
                        d.child(note("Not available for this Weave or this computer.".into(), muted))
                    }),
            );
        }
        col.into_any_element()
    }

    fn tabs(&self, cx: &Context<Self>) -> impl IntoElement {
        let h = cx.entity().downgrade();
        let bar = TabBar::new(SharedString::from("plugins:tabs"), PLUGIN_TABS).current(self.tab).on_select(
            move |i, _, cx| {
                let _ = h.update(cx, |d, cx| d.set_tab(i, cx));
            },
        );
        let pane = if self.tab == CATALOG_TAB { self.catalog_pane(cx) } else { self.installed_pane(cx) };
        let name = format!("plugins-tab:{}", PLUGIN_TABS[self.tab].to_lowercase());
        div().h(px(460.0)).child(TabWidget::new(
            bar,
            div()
                .id(SharedString::from(name.clone()))
                .size_full()
                .overflow_y_scroll()
                .debug_selector(sel(name))
                // Room for the scroll bar beside the rows' buttons.
                .child(div().pr_3().child(pane)),
        ))
    }

    /// What is going on, or how the last thing went; then Rescan and Close.
    fn footer(&self, cx: &Context<Self>) -> impl IntoElement {
        let (muted, danger) = (cx.theme().muted_foreground, cx.theme().danger);
        let said = match (&self.busy, &self.notice) {
            (Some(doing), _) => Some((muted, doing.clone())),
            (None, Some((true, said))) => Some((muted, said.clone())),
            (None, Some((false, why))) => Some((danger, why.clone())),
            (None, None) => None,
        };
        let rescan = Press {
            id: "plugins:rescan".into(),
            label: "Rescan".into(),
            primary: false,
            action: PluginDialogAction::Rescan,
        };
        let handle = cx.entity().downgrade();
        // Close works while the window is busy: the work goes on without it.
        let close = crate::lace_button("plugins:close", "Close").on_click(move |_, cx| {
            let _ = handle.update(cx, |_, cx| cx.emit(PluginDialogAction::Close));
        });
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .debug_selector(sel("plugins:said".into()))
                    .children(said.map(|(ink, said)| div().text_color(ink).child(SharedString::from(said)))),
            )
            .child(self.button(rescan, cx))
            .child(div().debug_selector(sel("plugins:close".into())).child(close))
    }
}

/// A line of quiet text.
fn note(text: String, ink: gpui_kit::Hsla) -> gpui_kit::Div {
    div().text_sm().text_color(ink).child(SharedString::from(text))
}

/// One kind of problem in a box: what is wrong, how often, one example, and
/// what helps.
fn problem_box(p: &Problem) -> impl IntoElement {
    let mut about = p.about.chars();
    let mut title =
        about.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + about.as_str());
    let mut message = p.example.clone();
    if p.count > 1 {
        title = format!("{title} ({} times)", p.count);
        message = format!("For example: {message}");
    }
    if let Some(fix) = &p.fix {
        message = format!("{message}\n{fix}");
    }
    Alert::new(if p.error { Tone::Danger } else { Tone::Warning }, message).title(title)
}

impl Render for PluginDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, popover, popover_fg) = (theme.border, theme.popover, theme.popover_foreground);
        crate::dialog_backdrop()
            .key_context(PLUGIN_DIALOG_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &DismissPluginDialog, _, cx| cx.emit(PluginDialogAction::Close)))
            .child(
                div()
                    .w(px(640.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(popover)
                    .text_color(popover_fg)
                    .shadow_lg()
                    .debug_selector(sel("plugin-dialog".into()))
                    .child(div().font_weight(gpui_kit::FontWeight::BOLD).child("Plugins"))
                    .child(self.tabs(cx))
                    .child(self.footer(cx)),
            )
    }
}

/// What a piece of the dialog's work ends in: what to say, or why not.
type Said = Result<String, String>;

impl WeaveWindow {
    /// Run what the Plugins dialog asks for: open or close it, or change what
    /// is loaded and show how things stand then.
    pub fn plugin_dialog_action(
        &mut self,
        action: PluginDialogAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use PluginDialogAction as A;
        // The pressed button may be gone once the work is done, and the keyboard
        // with it: the dialog takes it back, so Escape still closes it.
        if let Some(dialog) = &self.plugin_dialog {
            window.focus(&dialog.focus_handle(cx), cx);
        }
        match action {
            A::Open => {
                crate::ensure_lace(&self.style.theme, cx);
                let snapshot = PluginSnapshot::of(&mut self.canvas);
                let dialog = cx.new(|cx| PluginDialog::new(snapshot, cx));
                cx.subscribe_in(&dialog, window, |w, _, a: &A, window, cx| {
                    w.plugin_dialog_action(a.clone(), window, cx);
                })
                .detach();
                window.focus(&dialog.focus_handle(cx), cx);
                self.plugin_dialog = Some(dialog);
                cx.notify();
            }
            A::Close => {
                self.plugin_dialog = None;
                self.focus_canvas(window, cx);
                cx.notify();
            }
            A::Rescan => self.show_plugins(None, cx),
            A::Load(id) => self.plugin_work(
                format!("Loading {}…", short_name(&id)),
                move |w| w.load_plugin(&id, false),
                window,
                cx,
            ),
            A::Allow(id) => self.plugin_work(
                format!("Loading {}…", short_name(&id)),
                move |w| w.load_plugin(&id, true),
                window,
                cx,
            ),
            A::Reload { id, components } => self.plugin_work(
                format!("Reloading {}…", short_name(&id)),
                move |w| w.reload_plugin(&id, &components),
                window,
                cx,
            ),
            A::Unload(id) => self.plugin_work(
                format!("Unloading {}…", short_name(&id)),
                move |w| w.unload_plugin(&id),
                window,
                cx,
            ),
            A::Install(id) => self.install_plugin(id, window, cx),
        }
    }

    /// Say what is about to happen, let a frame draw it, then do it here: the
    /// plugin host lives on this thread, and starting a plugin may take a
    /// second or two.
    fn plugin_work(
        &mut self,
        doing: String,
        work: impl FnOnce(&mut Self) -> Said + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.plugins_busy(doing, cx) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DRAW_FIRST).await;
            let _ = this.update(cx, |w, cx| w.change_plugins(work, cx));
        })
        .detach();
    }

    /// Download plugin *id* off this thread, then load it. A running older
    /// version stops first, since its files are about to be replaced, and
    /// runs again if the download fails.
    fn install_plugin(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = short_name(&id);
        if !self.plugins_busy(format!("Downloading {name}…"), cx) {
            return;
        }
        let was_running = self.plugin_dialog.as_ref().is_some_and(|d| {
            let mut plugins = d.read(cx).snapshot.plugins.iter();
            plugins.any(|p| p.id == id && p.state == PluginState::Loaded)
        });
        if was_running && let Err(why) = self.unload_plugin(&id) {
            self.show_plugins(Some(Err(why)), cx);
            return;
        }
        let job = match self.canvas.client.plugins_installer(&id) {
            Ok(job) => job,
            Err(e) => {
                self.show_plugins(Some(Err(e.message)), cx);
                return;
            }
        };
        let download = cx.background_executor().spawn(async move { job() });
        cx.spawn_in(window, async move |this, cx| {
            let installed = download.await;
            let _ = this.update(cx, |w, cx| {
                w.change_plugins(
                    move |w| match installed {
                        Ok(_) => w.load_plugin(&id, false),
                        Err(e) => {
                            if was_running {
                                let _ = w.load_plugin(&id, false);
                            }
                            Err(format!("{name} was not installed: {}", e.message))
                        }
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Show what the dialog waits for; `false` while it waits already.
    fn plugins_busy(&mut self, doing: String, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = &self.plugin_dialog else { return false };
        dialog.update(cx, |d, cx| {
            if d.busy.is_some() {
                return false;
            }
            d.busy = Some(doing);
            cx.notify();
            true
        })
    }

    /// Do *work* on the plugin host, then have the window follow it: the
    /// graph and the kinds that can be placed, the plugins' own views, and
    /// the dialog.
    fn change_plugins(&mut self, work: impl FnOnce(&mut Self) -> Said, cx: &mut Context<Self>) {
        self.flush_all_edits(cx);
        let before = self.plugin_views();
        let said = work(self);
        let after = self.plugin_views();
        let selected = self.canvas.selection.clone();
        let reread = self.canvas.reread();
        crate::report(&mut self.status, reread);
        self.canvas.selection = selected;
        self.canvas.selection.retain(|uid| self.canvas.graph.nodes.contains_key(uid));
        if before != after {
            // The views of the plugins that run now, and only those: a window
            // opens with no others ([`crate::default_extensions`]).
            let mut extensions = crate::default_extensions();
            for line in crate::register_agent_ui(&mut extensions, &after) {
                eprintln!("weave-gpui: agent UI: {line}");
            }
            if let Some(window) = self.host.window_id {
                self.extensions.notify_window_closed(window);
            }
            self.set_extensions(extensions);
        }
        self.show_plugins(Some(said), cx);
    }

    /// The loaded plugins that bring views of their own, as `plugins.list`
    /// says them.
    fn plugin_views(&mut self) -> J {
        let list = self.canvas.client.call("plugins.list", json!({})).unwrap_or_default();
        let sets = list["sets"].as_array().into_iter().flatten().filter(|s| !s["ui"].is_null());
        json!({"sets": sets.collect::<Vec<_>>()})
    }

    /// Count the plugins that wait for a person's OK, for the toolbar's button.
    pub fn count_waiting_plugins(&mut self) {
        self.plugins_waiting = PluginSnapshot::of(&mut self.canvas).waiting();
    }

    /// Give the open dialog the plugins as they are now, and *said*.
    fn show_plugins(&mut self, said: Option<Said>, cx: &mut Context<Self>) {
        cx.notify();
        let snapshot = PluginSnapshot::of(&mut self.canvas);
        self.plugins_waiting = snapshot.waiting();
        let Some(dialog) = self.plugin_dialog.clone() else {
            // Closed meanwhile: a failure still has to reach the person.
            if let Some(Err(why)) = said {
                self.status = Some(why);
            }
            return;
        };
        dialog.update(cx, |d, cx| {
            d.snapshot = snapshot;
            d.busy = None;
            d.notice = said.map(|said| match said {
                Ok(said) => (true, said),
                Err(why) => (false, why),
            });
            cx.notify();
        });
    }

    fn load_plugin(&mut self, id: &str, allow: bool) -> Said {
        let report = self.canvas.client.plugins_load_set(id, allow).map_err(|e| e.message)?;
        let name = short_name(id);
        let sets: Vec<&J> = report["sets"].as_array().into_iter().flatten().collect();
        let loaded: Vec<String> = sets
            .iter()
            .filter(|s| s["outcome"] == "loaded")
            .map(|s| short_name(s["id"].as_str().unwrap_or_default()))
            .collect();
        let own = sets.iter().find(|s| s["id"] == id);
        if own.is_none_or(|s| s["outcome"] != "refused") {
            return Ok(match loaded.as_slice() {
                [] => format!("{name} already runs."),
                _ => format!("Loaded {}.", loaded.join(", ")),
            });
        }
        let rules: Vec<&str> = own
            .into_iter()
            .flat_map(|s| s["findings"].as_array().into_iter().flatten())
            .filter(|f| f["severity"] == "error")
            .filter_map(|f| f["rule"].as_str())
            .collect();
        // Waiting for a person or for another plugin is no failure.
        if rules.iter().all(|r| *r == "WL314") {
            Ok(format!("{name} is installed and needs your OK."))
        } else if allow && rules.iter().all(|r| *r == "WL306") {
            Ok(format!("{name} is allowed, and waits for the plugins it uses."))
        } else {
            Err(format!("{name} did not load: see its row."))
        }
    }

    fn reload_plugin(&mut self, id: &str, components: &[String]) -> Said {
        for component in components {
            let params = json!({"set": id, "component": component});
            let done = self.canvas.client.call("plugins.reload", params).map_err(|e| e.message)?;
            for report in done["reports"].as_array().into_iter().flatten() {
                if report["outcome"] == "refused" {
                    let why = problems(&report["findings"], &[]);
                    let why = why.first().map(|p| p.example.clone()).unwrap_or_default();
                    return Err(format!("{} keeps its old build: {why}", short_name(id)));
                }
            }
        }
        Ok(format!("Reloaded {}.", short_name(id)))
    }

    fn unload_plugin(&mut self, id: &str) -> Said {
        let done = self.canvas.client.call("plugins.unload", json!({"set": id})).map_err(|e| e.message)?;
        let name = short_name(id);
        let back = "It loads again the next time Weave starts.";
        Ok(match done["open"].as_u64().unwrap_or(0) {
            0 => format!("Unloaded {name}. {back}"),
            1 => format!("Unloaded {name}. {back} Its node in the graph stays."),
            n => format!("Unloaded {name}. {back} Its {n} nodes in the graph stay."),
        })
    }

    /// The dialog's entity, while it is open.
    pub fn plugin_dialog(&self) -> Option<Entity<PluginDialog>> {
        self.plugin_dialog.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(rule: &str, message: &str) -> J {
        json!({"rule": rule, "severity": "error", "message": message, "about": format!("about {rule}")})
    }

    fn set(id: &str, state: &str) -> J {
        json!({"id": id, "title": short_name(id), "version": "1.0.0", "state": state, "kinds": [],
               "waits": [], "requires": [], "changed": [], "findings": []})
    }

    fn states(overview: &J) -> Vec<PluginState> {
        let snapshot = PluginSnapshot::from_overview(overview, |k| k.clone());
        snapshot.plugins.into_iter().map(|p| p.state).collect()
    }

    #[test]
    fn a_refusals_findings_are_grouped_by_cause() {
        let findings = json!([
            finding("WL124", "a has no module"),
            finding("WL306", "it requires x/y. Run weave-control plugins.ensure x/z"),
            finding("WL124", "b has no module"),
            {"rule": "WL900", "severity": "info", "message": "fine"},
        ]);
        let found = problems(&findings, &[]);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!((found[0].count, found[0].example.as_str()), (2, "a has no module"));
        assert_eq!(found[1].example, "it requires x/y.", "no command line to run");
    }

    #[test]
    fn a_plugin_is_refused_only_for_something_wrong_with_it() {
        let mut asks = set("p/asks", "refused");
        asks["waits"] = json!(["use the GPU"]);
        asks["findings"] = json!([finding("WL314", "not granted: use the GPU")]);
        let mut follows = set("p/follows", "refused");
        follows["requires"] = json!(["p/asks"]);
        follows["findings"] = json!([finding("WL306", "it requires p/asks, which does not load")]);
        let mut broken = set("p/broken", "refused");
        broken["findings"] = json!([finding("WL315", "it did not start")]);
        let overview = json!({"sets": [asks, follows, broken, set("p/off", "off"), set("p/on", "loaded")], "catalog": []});
        assert_eq!(
            states(&overview),
            [
                PluginState::NeedsOk,
                PluginState::WaitsFor(vec!["p/asks".into()]),
                PluginState::Refused,
                PluginState::Off,
                PluginState::Loaded,
            ]
        );
    }

    #[test]
    fn a_missing_requirement_the_catalog_has_can_be_installed() {
        let mut lone = set("p/lone", "refused");
        lone["requires"] = json!(["p/base", "p/unknown"]);
        lone["findings"] = json!([finding("WL306", "it requires p/base, which is not installed")]);
        let overview = json!({"sets": [lone], "catalog": [
            {"id": "p/base", "version": "1.0.0", "available": true, "newer": false, "requires": []}]});
        let snapshot = PluginSnapshot::from_overview(&overview, |k| k.clone());
        assert_eq!(snapshot.plugins[0].missing, ["p/base"]);
        assert_eq!(snapshot.plugins[0].state, PluginState::Refused);
    }
}

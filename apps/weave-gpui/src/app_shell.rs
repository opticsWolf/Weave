// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A compiled Weave graph as a standalone GPUI desktop application (M7.2,
//! `weave-dev compile --target app`).
//!
//! The graph's **mirror contract** is the whole UI: one control, `Action`
//! button, `Progress` bar or `Display` per mirrored field, each in a panel of
//! its own (the inspector's panel body draws them exactly as a
//! mirror does in Weave), around no canvas at all. There is nothing to pan,
//! nothing to select and nothing to place: the editor's canvas panel is never
//! built, so `debug_bounds("canvas")` is `None` in an app and its toolbar --
//! `tool:undo`, `tool:arrange`, the `File` menu, `rev N *` -- is never drawn
//! either. What replaces it is a compact **app bar**: the app's title, `Run`
//! (the graph's evaluation), the theme cycle, a toggle per registered
//! `DockExtension` (a compiled Silk app's decision inbox and grant manager)
//! and the last refusal or failure.
//!
//! Everything else is the window's own: the panels are
//! [`PanelKind::Mirror`](weave_view::panels::PanelKind::Mirror)s with the
//! app's `section`/`order` layout hints, the dock is the same Lace
//! `DockArea` the editor uses ([`crate::dock`]), and the polls, extension
//! host, window-close pruning and themes are shared, so a compiled app's
//! `Action` button fires and its `Display` updates exactly as in `weave.exe`.
//!
//! [`WeaveWindow::open_app`] opens one; [`run_app`] is what a generated
//! `main` calls.

use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Bounds, Context, FontWeight, SharedString, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, size,
};
use serde_json::json;

use weave_view::{Client, panels};

use crate::menu::{MenuCommand, StyleCommand};
use crate::{DEFAULT_THEME, TOOLBAR, WeaveWindow, dock_parts, sel, weave_gpui_ext};

/// One mirrored surface of a compiled app: the node whose form is a panel,
/// and where the app's layout puts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppSurface {
    /// The node the panel mirrors.
    pub uid: String,
    /// The panel's title (the node's own, as the compiler read it).
    pub title: String,
    /// The section it shares a pane with (`Some("inputs")`,
    /// `Some("outputs")`, ...); `None` is the one default section.
    pub section: Option<String>,
    /// Where it sits among the panels, lowest first.
    pub order: i32,
}

/// What a compiled app's window is: its title, the mirrored surfaces its
/// dock is built from, and whether a registered `DockExtension` (a Silk
/// dock) may be shown.
#[derive(Clone, Debug)]
pub struct AppShellConfig {
    pub title: String,
    pub surfaces: Vec<AppSurface>,
    /// `--features silk`'s docks: the decision inbox and the grant manager.
    /// `false` leaves every one of them closed and offers no toggle.
    pub show_ext_docks: bool,
}

impl WeaveWindow {
    /// Open a compiled, canvas-free GPUI desktop application over *client*
    /// driven strictly by *config*'s mirrored surfaces.
    ///
    /// The panels are the app's surfaces -- sorted stably by `(order, the
    /// order they were given)` -- and nothing else: no inspector, no canvas,
    /// no graph-editing action. A graph with no mirrored surface has no
    /// application to draw, so it is refused here the way `weave-dev
    /// compile --target app` refuses it (`WC005`).
    pub fn open_app(client: Box<dyn Client>, config: AppShellConfig) -> Result<Self, weave_view::ViewError> {
        if config.surfaces.is_empty() {
            return Err(weave_view::ViewError::new(
                // `WC005`'s runtime counterpart: there is nothing to draw.
                -32602,
                "an app shell needs at least one mirrored surface (WC005: mirror a control or a display, or pass --auto-surface)",
            ));
        }
        let mut window = Self::open(client)?;
        window.install_app(config);
        Ok(window)
    }

    /// Become *config*'s app: its title, its panels, and no inspector.
    fn install_app(&mut self, config: AppShellConfig) {
        let mut surfaces: Vec<(usize, &AppSurface)> = config.surfaces.iter().enumerate().collect();
        // Stable by `(order, original index)`: two surfaces of one order keep
        // the order the compiler gave them.
        surfaces.sort_by_key(|(i, surface)| (surface.order, *i));
        let mut panels = panels::Panels::default();
        for (_, surface) in surfaces {
            let title = surface.title.trim();
            panels.panels.push(panels::Panel {
                key: panels::mirror_key(&surface.uid),
                title: if title.is_empty() { surface.uid.clone() } else { title.to_string() },
                kind: panels::PanelKind::Mirror { uid: surface.uid.clone() },
                // A compiled app has no selection to follow and no panel
                // commands: every surface is shown from the first frame.
                hidden: false,
                section: surface.section.clone(),
                order: Some(surface.order),
            });
        }
        self.panels = panels;
        // There is no graph to centre on: the canvas the viewport would frame
        // is not drawn.
        self.cards.center_on_open = false;
        let show_ext_docks = config.show_ext_docks;
        self.app = Some(config);
        // The window is the app, not a file of Weave's: no path, no title of
        // the editor's.
        self.file.path = None;
        if !show_ext_docks {
            for open in self.docks.ext_open.values_mut() {
                *open = false;
            }
        }
    }

    /// Whether this window is a compiled app, and what it draws (tests read
    /// it).
    pub fn app_config(&self) -> Option<&AppShellConfig> {
        self.app.as_ref()
    }

    /// The app's whole frame: the app bar, an agent's relaunch banner, and
    /// the dock of mirrored panels and extension docks. No canvas, no editor
    /// toolbar, no canvas or file key bindings.
    ///
    /// Like the editor's frame, this one decides nothing (W4.2): a panel's edit
    /// is committed by the handler that takes the keyboard away from it, and
    /// the title by [`WeaveWindow::refresh_title`]. Its one piece of frame work
    /// is the dock's placement pass ([`crate::DockHost::place_app`]), which only
    /// places what the panels already hold.
    pub(crate) fn render_app(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();
        self.docks.place_app(&mut dock_parts!(self), &this, window, cx);
        let bar = self.app_bar(cx);
        // §17.3: an agent's restart request, above the dock until a person
        // answers it (a compiled app is no more restarted by itself, D79).
        let banner = crate::menu::MenuBar::of(self).banner(cx);
        let dock = self.docks.sidebars.clone();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(bar)
            .children(banner)
            .child(div().flex_1().w_full().min_h_0().children(dock))
            .into_any_element()
    }

    /// Show the app's title in the window's title bar, when it changed: the
    /// first frame names the window with it, and
    /// [`WeaveWindow::refresh_title`] keeps it in step after that.
    pub(crate) fn show_app_title(&mut self, window: &mut Window) {
        let Some(title) = self.app.as_ref().map(|app| app.title.clone()) else { return };
        if title != self.file.title {
            window.set_window_title(&title);
            self.file.title = title;
        }
    }

    /// The app bar: the app's title, `Run`, the theme cycle, a toggle per
    /// registered dock extension, and what went wrong last.
    fn app_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let title = self.app.as_ref().map(|app| app.title.clone()).unwrap_or_default();
        let theme = format!("Theme: {}", self.style.theme.lace);
        let mut bar = div()
            .id("app-bar")
            .debug_selector(sel("app-bar".into()))
            .h(px(TOOLBAR))
            .w_full()
            .flex()
            .gap_2()
            .items_center()
            .px_2()
            .bg(cx.theme().title_bar)
            .text_color(cx.theme().foreground)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .debug_selector(sel("app-title".into()))
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(title)),
            )
            .child(self.app_button("app-run", "Run", MenuCommand::Action(weave_view::actions::EVALUATE), cx))
            .child(self.app_button("app-theme", &theme, MenuCommand::Style(StyleCommand::NextPalette), cx));
        if self.app.as_ref().is_some_and(|app| app.show_ext_docks) {
            let exts: Vec<std::sync::Arc<dyn weave_gpui_ext::DockExtension>> =
                self.extensions.dock_extensions().cloned().collect();
            for ext in exts {
                let id = ext.id().to_string();
                let label = ext.title().to_string();
                let open = self.docks.ext_open.get(&id).copied().unwrap_or(false);
                let mut slot = div().debug_selector(sel(format!("app-dock:{id}")));
                if open {
                    // A dock that is up says so, as the editor's menu checks do.
                    slot = slot.text_color(cx.theme().colors.primary);
                }
                let handle = cx.entity().downgrade();
                let button =
                    crate::push_button(&self.style.theme, format!("app-dock:{id}"), &label, true, cx)
                        .on_click(move |_, cx| {
                            let id = id.clone();
                            let _ =
                                handle.update(cx, |w, cx| w.docks.toggle_ext_panel(&w.extensions, &id, cx));
                        });
                bar = bar.child(slot.child(button));
            }
        }
        bar.children(self.status.clone().map(|status| {
            div()
                .text_color(cx.theme().danger)
                .debug_selector(sel("status".into()))
                .child(SharedString::from(status))
        }))
        .into_any_element()
    }

    /// A Lace button in the app bar, under debug selector *id*.
    fn app_button(&self, id: &str, label: &str, command: MenuCommand, cx: &mut Context<Self>) -> AnyElement {
        let handle = cx.entity().downgrade();
        let button = crate::push_button(&self.style.theme, id.to_string(), label, true, cx).on_click(
            move |window, cx| {
                let _ = handle.update(cx, |w, cx| w.dispatch_menu_command(command.clone(), window, cx));
            },
        );
        div().debug_selector(sel(id.to_string())).child(button).into_any_element()
    }
}

/// Launch a compiled standalone GPUI desktop application window over *client*.
///
/// What a generated `--target app` `main` calls: subscribe to the host's
/// events, open [`WeaveWindow::open_app`] with *extensions*, then run the
/// application with a 1100x760 centred window polling the host every 25 ms.
/// There is no `guard_close` prompt (an app is not a document to lose) and,
/// on exit, Silk is shut down in §4.1's order when the build links it
/// (`--features silk`).
pub fn run_app(
    client: Box<dyn Client>,
    config: AppShellConfig,
    theme: Option<String>,
    extensions: weave_gpui_ext::ExtensionRegistry,
) -> Result<(), String> {
    let mut client = client;
    let _ = client.call("events.subscribe", json!({ "since": 0 }));
    let mut window =
        WeaveWindow::open_app(client, config).map_err(|error| error.to_string())?.with_extensions(extensions);
    let theme = theme.unwrap_or_else(|| DEFAULT_THEME.to_string());
    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        // The node theme and, from the same Lace palette, the kit's chrome.
        if !window.set_theme(&theme, cx) {
            window.set_theme(DEFAULT_THEME, cx);
        }
        let bounds = Bounds::centered(None, size(px(1100.0), px(760.0)), cx);
        gpui_kit::open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            cx,
            move |_win, cx| {
                cx.new(move |cx| {
                    crate::CanvasController::start_polling(Duration::from_millis(25), cx);
                    window
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    // The window closed: §4.1's shutdown, in order and bounded, before the
    // process goes.
    #[cfg(feature = "silk")]
    let _ = weave_silk::runtime::shutdown_attached();
    Ok(())
}

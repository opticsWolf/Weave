// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Column-chooser controls for `text` and `list` fields carrying `columns_of`.
//!
//! Implemented as `RenderOnce` elements so they render inside
//! `lace_widgets::with_font_scale` and read the already-scaled `cx.lace()`
//! style at every zoom (50 %, 100 %, 200 %). Styled with Lace's `ComboBox`,
//! `LineEdit`, and `ToolButton` rules, with:
//! - virtualized scrolling (`uniform_list`) for both the popup and chosen list,
//! - lazy filtering and `HashSet`-backed lookups so closed choosers do zero
//!   per-frame column work even with thousands of columns,
//! - Unicode case-insensitive search (`str::to_lowercase`),
//! - highlight initialized on the chosen column and focus returned to the field
//!   on pick or Escape,
//! - wheel event isolation so scrolling the popup never pans/zooms the canvas,
//! - click-on-trigger closing properly instead of reopening after mouse-down-out,
//! - keyboard navigation and editing in the chosen list (Up/Down, Delete,
//!   Alt+Up/Alt+Down),
//! - error marks and tooltips for saved names missing from the connected table.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::gpui::{
    Element, GlobalElementId, InspectorElementId, KeyDownEvent, LayoutId, ScrollStrategy,
    UniformListScrollHandle, anchored, deferred, uniform_list,
};

/// Defers `RenderOnce::render` until `request_layout` so it runs inside
/// `lace_widgets::with_font_scale` on zoomed nodes (works on both `gpui` and `gpui-fast`).
pub(crate) struct OnceEl<T>(Option<T>);

impl<T> OnceEl<T> {
    pub(crate) fn new(el: T) -> Self {
        OnceEl(Some(el))
    }
}

impl<T: RenderOnce> Element for OnceEl<T> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let mut el = self.0.take().expect("OnceEl rendered once").render(window, cx).into_any_element();
        let layout_id = el.request_layout(window, cx);
        (layout_id, el)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        el: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        el.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        el: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        el.paint(window, cx);
    }
}
use lace_widgets::controls::{LineEdit, ToolButton, apply_face, child_id};
use lace_widgets::glyph::{self, Dir};
use lace_widgets::style::rules::{self, ButtonKind};
use lace_widgets::style::{ActiveStyle as _, State, hsla};
use weave_view::form::ColumnChoice;

use super::*;

type PickName = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Called with the field's new widget value when the person changes it.
pub(crate) type SetValue = Rc<dyn Fn(J, &mut App)>;

const MAX_VISIBLE_ROWS: usize = 10;
const EMPTY_MSG: &str = "There is nothing to choose from.";
const NO_MATCH_MSG: &str = "No matches.";
const ALL_CHOSEN_MSG: &str = "All columns are already selected.";
const CHOOSE_PLACEHOLDER: &str = "Choose a column";

#[derive(Clone)]
struct PickerState {
    open: bool,
    /// When a press inside the trigger fired `on_mouse_down_out`, skip the
    /// matching release `on_click` so clicking an open field closes it.
    skip_next_click: bool,
    query: String,
    search: Option<Entity<InputState>>,
    highlight: Option<usize>,
    hovered_row: Option<usize>,
    width: f32,
    trigger_bounds: Bounds<Pixels>,
    scroll: UniformListScrollHandle,
    _search_sub: Option<Rc<Subscription>>,
}

impl Default for PickerState {
    fn default() -> Self {
        Self {
            open: false,
            skip_next_click: false,
            query: String::new(),
            search: None,
            highlight: None,
            hovered_row: None,
            width: 0.0,
            trigger_bounds: Bounds::default(),
            scroll: UniformListScrollHandle::new(),
            _search_sub: None,
        }
    }
}

#[derive(Clone)]
struct ListState {
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
}

impl Default for ListState {
    fn default() -> Self {
        Self { selected: None, scroll: UniformListScrollHandle::new() }
    }
}

fn ensure_search_input(ui: &Entity<PickerState>, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    if let Some(existing) = ui.read(cx).search.clone() {
        return existing;
    }
    let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search..."));
    let ui_weak = ui.downgrade();
    let sub = cx.subscribe(&search, move |state, ev: &InputEvent, cx| {
        if matches!(ev, InputEvent::Change)
            && let Some(ui) = ui_weak.upgrade()
        {
            let q = state.read(cx).value().to_string();
            ui.update(cx, |u, cx| {
                u.query = q;
                u.highlight = Some(0);
                u.hovered_row = None;
                u.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            });
        }
    });
    ui.update(cx, |u, _| {
        u.search = Some(search.clone());
        u._search_sub = Some(Rc::new(sub));
    });
    search
}

/// Filter *choices* lazily (only called while open) using the same Unicode case
/// folding as `Table`/`FilterRows`/`SortRows`.
fn filter_choices(
    choices: &[ColumnChoice],
    exclude: Option<&HashSet<String>>,
    query: &str,
) -> Vec<ColumnChoice> {
    let needle = query.to_lowercase();
    let has_needle = !needle.is_empty();
    choices
        .iter()
        .filter(|c| exclude.is_none_or(|ex| !ex.contains(&c.name)))
        .filter(|c| !has_needle || c.name.to_lowercase().contains(&needle))
        .cloned()
        .collect()
}

fn close_picker(
    ui: &Entity<PickerState>,
    search: &Option<Entity<InputState>>,
    restore_focus: Option<&gpui_kit::FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(input) = search {
        input.update(cx, |st, cx| st.set_value("", window, cx));
    }
    ui.update(cx, |u, cx| {
        u.open = false;
        u.query.clear();
        u.highlight = None;
        u.hovered_row = None;
        cx.notify();
    });
    if let Some(fh) = restore_focus {
        window.focus(fh, cx);
    }
}

fn open_picker(
    ui: &Entity<PickerState>,
    choices: Option<&[ColumnChoice]>,
    exclude: Option<&HashSet<String>>,
    selected_name: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) {
    let start_ix = choices.and_then(|cols| {
        let mut visible_ix = 0usize;
        let mut found = None;
        for c in cols {
            if exclude.is_some_and(|ex| ex.contains(&c.name)) {
                continue;
            }
            if selected_name == Some(c.name.as_str()) {
                found = Some(visible_ix);
                break;
            }
            visible_ix += 1;
        }
        found.or((visible_ix > 0).then_some(0))
    });
    let search = choices.is_some_and(|cols| !cols.is_empty()).then(|| ensure_search_input(ui, window, cx));
    ui.update(cx, |u, cx| {
        u.open = true;
        u.query.clear();
        u.hovered_row = None;
        u.highlight = start_ix;
        if let Some(ix) = start_ix {
            u.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        cx.notify();
    });
    if let Some(sf) = search {
        sf.update(cx, |st, cx| st.set_value("", window, cx));
        let fh = sf.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }
}

/// Reusable Lace-styled, scrollable, searchable column drop-down.
struct ColumnDropdown {
    id: String,
    face_label: String,
    placeholder: SharedString,
    /// The node input whose columns or keys these are.
    input: String,
    choices: Option<Arc<Vec<ColumnChoice>>>,
    exclude: Option<Arc<HashSet<String>>>,
    selected_name: Option<String>,
    missing_tip: Option<String>,
    disabled: bool,
    on_pick: PickName,
}

impl IntoElement for ColumnDropdown {
    type Element = OnceEl<Self>;
    fn into_element(self) -> Self::Element {
        OnceEl(Some(self))
    }
}

impl RenderOnce for ColumnDropdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let elem_id = ElementId::Name(SharedString::from(id.clone()));
        let ui = window.use_keyed_state(child_id(&elem_id, "col-ui"), cx, |_, _| PickerState::default());
        let focus = window.use_keyed_state(child_id(&elem_id, "col-focus"), cx, |_, cx| cx.focus_handle());
        let focus_handle = focus.read(cx).clone();

        // Read the already-scaled LaceStyle (inside `with_font_scale` on nodes).
        let style = cx.lace().clone();
        let sk = style.font_scale;
        let h = style.control_height;
        let row_h = (style.control_height - 2.0 * sk).max(12.0 * sk);
        let open = ui.read(cx).open && !self.disabled;

        let s = State { disabled: self.disabled, focused: focus_handle.is_focused(window), ..State::NORMAL };
        let face = rules::button_face(&style, s, ButtonKind::Normal);
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        let is_missing = self.missing_tip.is_some();
        let glyph = rules::combo_glyph(&style, s, &face);

        let is_empty = self.face_label.is_empty();
        let label_text = if is_empty { self.placeholder.to_string() } else { self.face_label.clone() };
        let text_color = if is_missing {
            danger
        } else if is_empty {
            muted
        } else {
            hsla(face.text)
        };

        let measure = ui.clone();
        let trigger = div()
            .id(elem_id.clone())
            .size_full()
            .flex()
            .items_center()
            .pl(px(6.0 * sk))
            .text_size(px(style.font_size))
            .text_color(text_color)
            .relative()
            .track_focus(&focus_handle)
            .debug_selector(sel(id.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(SharedString::from(label_text)),
            )
            .child(div().w(px(18.0 * sk)).h_full().flex_none().child(glyph::painter(move |b, window, _| {
                glyph::paint_chevron_at(window, b, Dir::Down, hsla(glyph), 7.0, sk)
            })))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let w = f32::from(bounds.size.width);
                        measure.update(cx, |u, _| {
                            u.width = w;
                            u.trigger_bounds = bounds;
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        let trigger = apply_face(trigger, &face, &style, style.control_radius);
        let trigger = if let Some(tip) = self.missing_tip {
            trigger.border_1().border_color(danger).text_color(danger).hint(tip)
        } else {
            trigger
        };

        let toggle_ui = ui.clone();
        let toggle_choices = self.choices.clone();
        let toggle_exclude = self.exclude.clone();
        let toggle_selected = self.selected_name.clone();
        let toggle_focus = focus_handle.clone();
        let trigger = if self.disabled {
            trigger
        } else {
            trigger.cursor_pointer().on_click(move |_, window, cx| {
                if toggle_ui.read(cx).skip_next_click {
                    toggle_ui.update(cx, |u, _| u.skip_next_click = false);
                    return;
                }
                if toggle_ui.read(cx).open {
                    let search = toggle_ui.read(cx).search.clone();
                    close_picker(&toggle_ui, &search, Some(&toggle_focus), window, cx);
                } else {
                    open_picker(
                        &toggle_ui,
                        toggle_choices.as_deref().map(Vec::as_slice),
                        toggle_exclude.as_deref(),
                        toggle_selected.as_deref(),
                        window,
                        cx,
                    );
                }
            })
        };

        // Closed: skip all filtering/allocation work (critical for 2,000+ columns).
        if !open {
            let key_ui = ui.clone();
            let key_choices = self.choices.clone();
            let key_exclude = self.exclude.clone();
            let key_selected = self.selected_name.clone();
            let disabled = self.disabled;
            return trigger
                .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                    if !disabled && matches!(ev.keystroke.key.as_str(), "enter" | "space" | "down") {
                        open_picker(
                            &key_ui,
                            key_choices.as_deref().map(Vec::as_slice),
                            key_exclude.as_deref(),
                            key_selected.as_deref(),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                })
                .into_any_element();
        }

        // Open: compute filtered list once for this frame.
        let query = ui.read(cx).query.clone();
        let filtered: Arc<Vec<ColumnChoice>> = Arc::new(
            self.choices
                .as_deref()
                .map(|cols| filter_choices(cols, self.exclude.as_deref(), &query))
                .unwrap_or_default(),
        );
        let filtered_len = filtered.len();
        let search_entity = self
            .choices
            .as_deref()
            .is_some_and(|cols| !cols.is_empty())
            .then(|| ensure_search_input(&ui, window, cx));

        let on_pick_for_keys = self.on_pick.clone();
        let filtered_for_keys = filtered.clone();
        let key_ui = ui.clone();
        let key_search = search_entity.clone();
        let key_focus = focus_handle.clone();
        let handle_open_key =
            move |ev: &KeyDownEvent, window: &mut Window, cx: &mut App| match ev.keystroke.key.as_str() {
                "escape" => {
                    close_picker(&key_ui, &key_search, Some(&key_focus), window, cx);
                    cx.stop_propagation();
                }
                "down" if filtered_len > 0 => {
                    key_ui.update(cx, |u, cx| {
                        let next = u.highlight.map_or(0, |i| (i + 1).min(filtered_len - 1));
                        u.highlight = Some(next);
                        u.hovered_row = None;
                        u.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
                "up" if filtered_len > 0 => {
                    key_ui.update(cx, |u, cx| {
                        let prev = u.highlight.map_or(filtered_len - 1, |i| i.saturating_sub(1));
                        u.highlight = Some(prev);
                        u.hovered_row = None;
                        u.scroll.scroll_to_item(prev, ScrollStrategy::Nearest);
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
                "enter" if filtered_len > 0 => {
                    let ix = key_ui.read(cx).highlight.or(key_ui.read(cx).hovered_row).unwrap_or(0);
                    if let Some(col) = filtered_for_keys.get(ix) {
                        on_pick_for_keys(col.name.clone(), window, cx);
                    }
                    close_picker(&key_ui, &key_search, Some(&key_focus), window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            };

        let trigger = trigger.on_key_down({
            let hk = handle_open_key.clone();
            move |ev, window, cx| hk(ev, window, cx)
        });

        let width = ui.read(cx).width.max(160.0 * sk);
        let hovered_row = ui.read(cx).hovered_row;
        let highlight = ui.read(cx).highlight;
        let scroll = ui.read(cx).scroll.clone();

        let body: AnyElement = match self.choices.as_deref() {
            None => div()
                .px(px(8.0 * sk))
                .py(px(6.0 * sk))
                .text_size(px(style.font_size))
                .text_color(muted)
                .debug_selector(sel(format!("{id}:empty")))
                .child(no_input_msg(&self.input))
                .into_any_element(),
            Some(cols) if cols.is_empty() => div()
                .px(px(8.0 * sk))
                .py(px(6.0 * sk))
                .text_size(px(style.font_size))
                .text_color(muted)
                .debug_selector(sel(format!("{id}:empty")))
                .child(EMPTY_MSG)
                .into_any_element(),
            Some(_) => {
                let mut col_box = div().flex().flex_col().gap(px(2.0 * sk));
                if let Some(search) = &search_entity {
                    col_box = col_box.child(
                        div()
                            .px(px(4.0 * sk))
                            .pt(px(2.0 * sk))
                            .h(px(h + 2.0 * sk))
                            .debug_selector(sel(format!("{id}:search")))
                            .child(
                                LineEdit::new(
                                    ElementId::Name(SharedString::from(format!("{id}:search"))),
                                    search,
                                )
                                .fill(),
                            ),
                    );
                }
                if filtered.is_empty() {
                    let msg = if query.is_empty() && self.exclude.is_some() {
                        ALL_CHOSEN_MSG
                    } else {
                        NO_MATCH_MSG
                    };
                    col_box = col_box.child(
                        div()
                            .px(px(8.0 * sk))
                            .py(px(6.0 * sk))
                            .text_size(px(style.font_size))
                            .text_color(muted)
                            .child(msg),
                    );
                } else {
                    let list_h = (filtered_len.min(MAX_VISIBLE_ROWS) as f32) * row_h;
                    let selected_name = self.selected_name.clone();
                    let list_items = filtered.clone();
                    let list_ui = ui.clone();
                    let list_search = search_entity.clone();
                    let list_focus = focus_handle.clone();
                    let list_pick = self.on_pick.clone();
                    let list_style = style.clone();
                    let list_id = ElementId::Name(SharedString::from(format!("{id}:list")));
                    let row_prefix = id.clone();

                    let list = uniform_list(list_id, filtered_len, move |range, _, _| {
                        range
                            .map(|i| {
                                let item = &list_items[i];
                                let is_active =
                                    hovered_row == Some(i) || (hovered_row.is_none() && highlight == Some(i));
                                let is_selected = selected_name.as_deref() == Some(item.name.as_str());
                                let row_state = State {
                                    hovered: is_active,
                                    selected: !is_active && is_selected,
                                    ..State::NORMAL
                                };
                                let (row_fill, row_text) = rules::menu_item(&list_style, row_state);
                                let hover_ui = list_ui.clone();
                                let pick_ui = list_ui.clone();
                                let pick_search = list_search.clone();
                                let pick_focus = list_focus.clone();
                                let pick = list_pick.clone();
                                let name = item.name.clone();
                                let dtype_color =
                                    if is_active { hsla(row_text).opacity(0.75) } else { muted };
                                div()
                                    .w_full()
                                    .px(px(3.0 * sk))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("{row_prefix}:row:{i}")))
                                            .w_full()
                                            .h(px(row_h))
                                            .px(px(6.0 * sk))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0 * sk))
                                            .rounded(px(list_style.control_radius))
                                            .text_color(hsla(row_text))
                                            .when_some(row_fill, |d, f| d.bg(hsla(f)))
                                            .cursor_pointer()
                                            .debug_selector(sel(format!("{row_prefix}:row:{i}")))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .child(SharedString::from(item.name.clone())),
                                            )
                                            .when(!item.dtype.is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .flex_none()
                                                        .text_size(px(
                                                            (list_style.font_size - 1.5 * sk).max(6.0 * sk)
                                                        ))
                                                        .text_color(dtype_color)
                                                        .child(SharedString::from(item.dtype.clone())),
                                                )
                                            })
                                            .on_hover(move |h, _, cx| {
                                                hover_ui.update(cx, |u, cx| {
                                                    if *h {
                                                        u.hovered_row = Some(i);
                                                        u.highlight = Some(i);
                                                    } else if u.hovered_row == Some(i) {
                                                        u.hovered_row = None;
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                            .on_click(move |_, window, cx| {
                                                pick(name.clone(), window, cx);
                                                close_picker(
                                                    &pick_ui,
                                                    &pick_search,
                                                    Some(&pick_focus),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                    )
                                    .into_any_element()
                            })
                            .collect()
                    })
                    .h(px(list_h))
                    .w_full()
                    .track_scroll(&scroll);
                    col_box = col_box.child(list);
                }
                col_box.into_any_element()
            }
        };

        let close_ui = ui.clone();
        let close_search = search_entity.clone();
        let popup_panel = lace_widgets::controls::container::popup_panel(&style)
            .occlude()
            .min_w(px(width))
            .max_w(px((width * 1.8).max(320.0 * sk)))
            .text_size(px(style.font_size))
            .debug_selector(sel(format!("{id}:popup")))
            .child(body)
            .on_scroll(|_, _, cx| {
                // Keep scrolling contained in the popup even at either end of the list.
                cx.stop_propagation();
            })
            .on_key_down(move |ev, window, cx| handle_open_key(ev, window, cx))
            .on_mouse_down_out(move |ev, window, cx| {
                let on_trigger = close_ui.read(cx).trigger_bounds.contains(&ev.position);
                close_picker(&close_ui, &close_search, None, window, cx);
                // Only the left button's press is followed by a click on the field.
                if on_trigger && ev.button == MouseButton::Left {
                    close_ui.update(cx, |u, _| u.skip_next_click = true);
                }
            });

        let tb = ui.read(cx).trigger_bounds;
        let popup_pos = point(tb.origin.x, tb.origin.y + tb.size.height + px(2.0 * sk));
        let popup =
            deferred(anchored().position(popup_pos).snap_to_window_with_margin(px(8.0)).child(popup_panel))
                .with_priority(1)
                .into_any_element();

        trigger.child(popup).into_any_element()
    }
}

/// What a chooser without a list says: which input it waits for, whether that
/// takes a table (its columns) or any value (a dictionary's keys).
fn no_input_msg(input: &str) -> SharedString {
    format!("Connect \"{input}\" to see the choices.").into()
}

/// Single-column chooser for a `text` control carrying `columns_of`.
pub(crate) fn column_combo(f: &Field, id: String, set: SetValue) -> AnyElement {
    let current = input_text(f);
    let missing_tip = f.missing_column_message(&current);
    let placeholder = match &f.widget {
        Widget::Text { placeholder, .. } if !placeholder.is_empty() => placeholder.clone(),
        _ => CHOOSE_PLACEHOLDER.into(),
    };
    let on_pick: PickName = Rc::new(move |name, _, cx| set(json!(name), cx));
    ColumnDropdown {
        id,
        face_label: current.clone(),
        placeholder: placeholder.into(),
        input: f.columns_of.clone().unwrap_or_default(),
        choices: f.column_choices.clone(),
        exclude: None,
        selected_name: (!current.is_empty()).then_some(current),
        missing_tip,
        disabled: !f.enabled,
        on_pick,
    }
    .into_any_element()
}

/// Multi-column chooser for a `list` control carrying `columns_of`.
struct ColumnList {
    set: SetValue,
    field: Field,
    id: String,
    height: Pixels,
}

impl IntoElement for ColumnList {
    type Element = OnceEl<Self>;
    fn into_element(self) -> Self::Element {
        OnceEl(Some(self))
    }
}

impl RenderOnce for ColumnList {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let f = &self.field;
        let chosen: Arc<Vec<String>> = Arc::new(list_items(&f.value));
        let chosen_len = chosen.len();
        let elem_id = ElementId::Name(SharedString::from(self.id.clone()));
        let state = window.use_keyed_state(child_id(&elem_id, "list-state"), cx, |_, _| ListState::default());
        let focus = window.use_keyed_state(child_id(&elem_id, "list-focus"), cx, |_, cx| cx.focus_handle());
        let focus_handle = focus.read(cx).clone();
        let selected = state.read(cx).selected.filter(|&i| i < chosen_len);
        let scroll = state.read(cx).scroll.clone();

        // Already-scaled LaceStyle (inside `with_font_scale` on nodes).
        let style = cx.lace().clone();
        let sk = style.font_scale;
        let h = style.control_height;
        let row_h = (style.control_height - 2.0 * sk).max(12.0 * sk);
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;

        // Build chosen-set once for O(1) checks in the add drop-down and Add all.
        let chosen_set: Arc<HashSet<String>> = Arc::new(chosen.iter().cloned().collect());
        let has_remaining = f
            .column_choices
            .as_deref()
            .is_some_and(|cols| cols.iter().any(|c| !chosen_set.contains(&c.name)));
        let type_map: Option<Arc<std::collections::HashMap<String, String>>> = f
            .column_choices
            .as_deref()
            .map(|cols| Arc::new(cols.iter().map(|c| (c.name.clone(), c.dtype.clone())).collect()));

        let (fill, line) = rules::popup(&style, State::NORMAL);
        let list_area = if chosen.is_empty() {
            let empty_msg: SharedString = match &f.widget {
                Widget::List { placeholder, .. } if !placeholder.is_empty() => {
                    SharedString::from(placeholder.clone())
                }
                _ => SharedString::from("No columns selected."),
            };
            let msg: SharedString = if f.column_choices.is_none() {
                no_input_msg(f.columns_of.as_deref().unwrap_or_default())
            } else {
                empty_msg
            };
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(hsla(fill))
                .border_1()
                .border_color(hsla(line))
                .rounded(px(style.control_radius))
                .px(px(6.0 * sk))
                .py(px(4.0 * sk))
                .text_size(px(style.font_size))
                .text_color(muted)
                .debug_selector(sel(format!("{}:items", self.id)))
                .child(msg)
                .into_any_element()
        } else {
            let list_id = ElementId::Name(SharedString::from(format!("{}:items", self.id)));
            let row_prefix = self.id.clone();
            let chosen_rows = chosen.clone();
            let name_set = f.column_name_set.clone();
            let input = f.columns_of.clone().unwrap_or_default();
            let list_style = style.clone();
            let st_rows = state.clone();
            let fh_rows = focus_handle.clone();
            let types = type_map;

            let ul = uniform_list(list_id, chosen_len, move |range, _, _| {
                range
                    .map(|i| {
                        let name = &chosen_rows[i];
                        let is_sel = selected == Some(i);
                        let is_missing =
                            !name.is_empty() && name_set.as_deref().is_some_and(|set| !set.contains(name));
                        let dtype = types
                            .as_deref()
                            .and_then(|m| m.get(name))
                            .map(String::as_str)
                            .unwrap_or_default();
                        let row_state = State { selected: is_sel, ..State::NORMAL };
                        let (row_fill, row_text) = rules::menu_item(&list_style, row_state);
                        let fg = if is_missing { danger } else { hsla(row_text) };
                        let st_click = st_rows.clone();
                        let fh_click = fh_rows.clone();
                        let mut row = div()
                            .id(SharedString::from(format!("{row_prefix}:item:{i}")))
                            .w_full()
                            .h(px(row_h))
                            .px(px(6.0 * sk))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0 * sk))
                            .rounded(px(list_style.control_radius))
                            .text_size(px(list_style.font_size))
                            .text_color(fg)
                            .when_some(row_fill, |d, f| d.bg(hsla(f)))
                            .when(is_missing, |d| d.border_1().border_color(danger))
                            .cursor_pointer()
                            .debug_selector(sel(format!("{row_prefix}:item:{i}")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(SharedString::from(name.clone())),
                            )
                            .when(!dtype.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px((list_style.font_size - 1.5 * sk).max(6.0 * sk)))
                                        .text_color(if is_sel { hsla(row_text).opacity(0.75) } else { muted })
                                        .child(SharedString::from(dtype.to_string())),
                                )
                            })
                            .on_click(move |_, window, cx| {
                                st_click.update(cx, |s, cx| {
                                    s.selected = Some(i);
                                    cx.notify();
                                });
                                window.focus(&fh_click, cx);
                            });
                        if is_missing {
                            row = row.hint(format!("\"{name}\" is not in \"{input}\"."));
                        }
                        div().w_full().px(px(2.0 * sk)).child(row).into_any_element()
                    })
                    .collect()
            })
            .size_full()
            .track_scroll(&scroll);

            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .bg(hsla(fill))
                .border_1()
                .border_color(hsla(line))
                .rounded(px(style.control_radius))
                .py(px(2.0 * sk))
                .debug_selector(sel(format!("{}:items", self.id)))
                .child(ul)
                .into_any_element()
        };

        let can_edit = f.name.is_some() && f.enabled;
        let set_keys = self.set.clone();
        let chosen_keys = chosen.clone();
        let st_keys = state.clone();

        let outer = div()
            .w_full()
            .h(self.height)
            .flex()
            .flex_col()
            .gap(px(4.0 * sk))
            .debug_selector(sel(self.id.clone()))
            .child(
                div()
                    .id(SharedString::from(format!("{}:focus-box", self.id)))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .track_focus(&focus_handle)
                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                        if chosen_keys.is_empty() {
                            return;
                        }
                        let key = ev.keystroke.key.as_str();
                        let alt = ev.keystroke.modifiers.alt;
                        match key {
                            "up" if alt && can_edit => {
                                if let Some(i) = selected.filter(|&i| i > 0) {
                                    let mut next = (*chosen_keys).clone();
                                    next.swap(i, i - 1);
                                    st_keys.update(cx, |s, cx| {
                                        s.selected = Some(i - 1);
                                        s.scroll.scroll_to_item(i - 1, ScrollStrategy::Nearest);
                                        cx.notify();
                                    });
                                    set_keys(json!(next), cx);
                                    cx.stop_propagation();
                                }
                            }
                            "down" if alt && can_edit => {
                                if let Some(i) = selected.filter(|&i| i + 1 < chosen_keys.len()) {
                                    let mut next = (*chosen_keys).clone();
                                    next.swap(i, i + 1);
                                    st_keys.update(cx, |s, cx| {
                                        s.selected = Some(i + 1);
                                        s.scroll.scroll_to_item(i + 1, ScrollStrategy::Nearest);
                                        cx.notify();
                                    });
                                    set_keys(json!(next), cx);
                                    cx.stop_propagation();
                                }
                            }
                            "up" => {
                                let prev = selected.map_or(chosen_keys.len() - 1, |i| i.saturating_sub(1));
                                st_keys.update(cx, |s, cx| {
                                    s.selected = Some(prev);
                                    s.scroll.scroll_to_item(prev, ScrollStrategy::Nearest);
                                    cx.notify();
                                });
                                cx.stop_propagation();
                            }
                            "down" => {
                                let next = selected.map_or(0, |i| (i + 1).min(chosen_keys.len() - 1));
                                st_keys.update(cx, |s, cx| {
                                    s.selected = Some(next);
                                    s.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
                                    cx.notify();
                                });
                                cx.stop_propagation();
                            }
                            "delete" | "backspace" if can_edit => {
                                if let Some(i) = selected {
                                    let mut next = (*chosen_keys).clone();
                                    next.remove(i);
                                    st_keys.update(cx, |s, cx| {
                                        s.selected = (!next.is_empty()).then(|| i.min(next.len() - 1));
                                        cx.notify();
                                    });
                                    set_keys(json!(next), cx);
                                    cx.stop_propagation();
                                }
                            }
                            _ => {}
                        }
                    })
                    .child(list_area),
            );

        if !can_edit {
            return outer.into_any_element();
        }

        // Add drop-down (lazily filters out chosen columns only while open).
        let (set_add, chosen_add, st_add) = (self.set.clone(), chosen.clone(), state.clone());
        let on_add: PickName = Rc::new(move |name, _, cx| {
            if chosen_add.iter().any(|c| c == &name) {
                return;
            }
            let mut next = (*chosen_add).clone();
            next.push(name);
            let idx = next.len() - 1;
            st_add.update(cx, |s, cx| {
                s.selected = Some(idx);
                s.scroll.scroll_to_item(idx, ScrollStrategy::Nearest);
                cx.notify();
            });
            set_add(json!(next), cx);
        });
        let add_combo = ColumnDropdown {
            id: format!("{}:add-combo", self.id),
            face_label: String::new(),
            placeholder: "Add column...".into(),
            input: f.columns_of.clone().unwrap_or_default(),
            choices: f.column_choices.clone(),
            exclude: Some(chosen_set.clone()),
            selected_name: None,
            missing_tip: None,
            disabled: false,
            on_pick: on_add,
        };

        let btn = |slug: &str, label: &str, disabled: bool, on_click: Box<dyn Fn(&mut App) + 'static>| {
            let id = format!("{}:{slug}", self.id);
            let button = ToolButton::new(ElementId::Name(SharedString::from(id.clone())), label.to_string())
                .disabled(disabled)
                .on_click(move |_, cx| on_click(cx));
            div().flex_none().h(px(h)).debug_selector(sel(id)).child(button).into_any_element()
        };

        let arrow_btn = |slug: &str, dir: Dir, disabled: bool, on_click: Box<dyn Fn(&mut App) + 'static>| {
            chevron_button(format!("{}:{slug}", self.id), dir, disabled, on_click)
        };

        let (set_all, chosen_all, choices_all, taken) =
            (self.set.clone(), chosen.clone(), f.column_choices.clone(), chosen_set);
        let add_all_btn = btn(
            "add-all",
            "Add all",
            !has_remaining,
            Box::new(move |cx| {
                let Some(cols) = choices_all.as_deref() else { return };
                let mut next = (*chosen_all).clone();
                for c in cols {
                    if !taken.contains(&c.name) {
                        next.push(c.name.clone());
                    }
                }
                set_all(json!(next), cx);
            }),
        );

        let (set_rm, chosen_rm, st_rm) = (self.set.clone(), chosen.clone(), state.clone());
        let rm_btn = btn(
            "remove",
            "\u{2212}",
            selected.is_none(),
            Box::new(move |cx| {
                let Some(i) = selected else { return };
                let mut next = (*chosen_rm).clone();
                next.remove(i);
                st_rm.update(cx, |s, cx| {
                    s.selected = (!next.is_empty()).then(|| i.min(next.len() - 1));
                    cx.notify();
                });
                set_rm(json!(next), cx);
            }),
        );

        let (set_up, chosen_up, st_up) = (self.set.clone(), chosen.clone(), state.clone());
        let up_btn = arrow_btn(
            "up",
            Dir::Up,
            selected.is_none_or(|i| i == 0),
            Box::new(move |cx| {
                let Some(i) = selected.filter(|&i| i > 0) else { return };
                let mut next = (*chosen_up).clone();
                next.swap(i, i - 1);
                st_up.update(cx, |s, cx| {
                    s.selected = Some(i - 1);
                    s.scroll.scroll_to_item(i - 1, ScrollStrategy::Nearest);
                    cx.notify();
                });
                set_up(json!(next), cx);
            }),
        );

        let (set_dn, chosen_dn, st_dn) = (self.set.clone(), chosen.clone(), state.clone());
        let dn_btn = arrow_btn(
            "down",
            Dir::Down,
            selected.is_none_or(|i| i + 1 >= chosen_len),
            Box::new(move |cx| {
                let Some(i) = selected.filter(|&i| i + 1 < chosen_dn.len()) else { return };
                let mut next = (*chosen_dn).clone();
                next.swap(i, i + 1);
                st_dn.update(cx, |s, cx| {
                    s.selected = Some(i + 1);
                    s.scroll.scroll_to_item(i + 1, ScrollStrategy::Nearest);
                    cx.notify();
                });
                set_dn(json!(next), cx);
            }),
        );

        let controls = div()
            .flex()
            .gap(px(4.0 * sk))
            .items_center()
            .child(div().flex_1().min_w_0().h(px(h)).child(add_combo))
            .child(add_all_btn)
            .child(rm_btn)
            .child(up_btn)
            .child(dn_btn);

        outer.child(controls).into_any_element()
    }
}

/// Square monochrome chevron button with normal, hover, active, and disabled
/// states matching `ToolButton`, shared by column lists and plain lists.
pub(crate) fn chevron_button(
    id: String,
    dir: Dir,
    disabled: bool,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    OnceEl(Some(ChevronButton { id, dir, disabled, on_click: Box::new(on_click) })).into_any_element()
}

/// [`chevron_button`]'s element. It reads the Lace style when it is laid
/// out, so it is as large as the buttons beside it on a zoomed node.
struct ChevronButton {
    id: String,
    dir: Dir,
    disabled: bool,
    on_click: Box<dyn Fn(&mut App)>,
}

impl RenderOnce for ChevronButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let ChevronButton { id, dir, disabled, on_click } = self;
        chevron_face(id, dir, disabled, cx.lace(), on_click)
    }
}

fn chevron_face(
    id: String,
    dir: Dir,
    disabled: bool,
    style: &lace_widgets::LaceStyle,
    on_click: Box<dyn Fn(&mut App)>,
) -> AnyElement {
    let sk = style.font_scale;
    let h = style.control_height;
    let s = State { disabled, ..State::NORMAL };
    let face = rules::button_face(style, s, ButtonKind::Normal);
    let hover_face = rules::button_face(style, State { hovered: true, ..s }, ButtonKind::Normal);
    let active_face = rules::button_face(style, State { pressed: true, ..s }, ButtonKind::Normal);
    let ink = hsla(face.text);
    let btn_el = div()
        .id(ElementId::Name(SharedString::from(id.clone())))
        .flex_none()
        .w(px(h))
        .h(px(h))
        .flex()
        .items_center()
        .justify_center()
        .debug_selector(sel(id))
        .child(glyph::painter(move |b, window, _| glyph::paint_chevron_at(window, b, dir, ink, 7.0, sk)));
    let btn_el = apply_face(btn_el, &face, style, style.control_radius);
    if disabled {
        btn_el.into_any_element()
    } else {
        btn_el
            .cursor_pointer()
            .hover(move |mut d| {
                if let Some(fill) = hover_face.fill {
                    d = d.bg(hsla(fill));
                }
                if let Some(line) = hover_face.line {
                    d = d.border_color(hsla(line));
                }
                d.text_color(hsla(hover_face.text))
            })
            .active(move |mut d| {
                if let Some(fill) = active_face.fill {
                    d = d.bg(hsla(fill));
                }
                if let Some(line) = active_face.line {
                    d = d.border_color(hsla(line));
                }
                d.text_color(hsla(active_face.text))
            })
            .on_click(move |_, _, cx| on_click(cx))
            .into_any_element()
    }
}

/// Multi-column chooser for a `list` control carrying `columns_of`.
pub(crate) fn column_list_box(f: &Field, id: String, height: Pixels, set: SetValue) -> AnyElement {
    ColumnList { set, field: f.clone(), id, height }.into_any_element()
}

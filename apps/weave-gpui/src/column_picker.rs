// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Column-chooser controls for `text` and `list` fields carrying `columns_of`.
//!
//! Styled with Lace's own `ComboBox` rules (`button_face`, `combo_glyph`,
//! `menu_item`, `popup_panel`, `apply_face`, `paint_chevron_at`) while adding
//! what large tables need: a scrollable virtualized popup (`uniform_list`),
//! substring search, muted column type labels, keyboard navigation, and error
//! marks for saved names missing from the connected table.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::gpui::{
    KeyDownEvent, ScrollStrategy, UniformListScrollHandle, anchored, deferred, uniform_list,
};
use lace_widgets::controls::{ToolButton, apply_face, child_id};
use lace_widgets::glyph::{self, Dir};
use lace_widgets::style::rules::{self, ButtonKind};
use lace_widgets::style::{ActiveStyle as _, State, hsla};
use weave_view::form::ColumnChoice;

use super::*;
use crate::inspector_pane::{Emitter, FieldRef, InspectorCommand, TallBox};

type PickIndex = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type PickName = Rc<dyn Fn(String, &mut Window, &mut App)>;

const MAX_VISIBLE_ROWS: usize = 10;
const NO_TABLE_MSG: &str = "Connect a table and run the graph to see columns.";
const EMPTY_TABLE_MSG: &str = "The table has no columns.";
const NO_MATCH_MSG: &str = "No matching columns.";
const CHOOSE_PLACEHOLDER: &str = "Choose a column";

#[derive(Clone)]
struct PickerState {
    open: bool,
    query: String,
    search: Option<Entity<InputState>>,
    highlight: Option<usize>,
    hovered_row: Option<usize>,
    width: f32,
    scroll: UniformListScrollHandle,
    _search_sub: Option<Rc<Subscription>>,
}

impl Default for PickerState {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            search: None,
            highlight: None,
            hovered_row: None,
            width: 0.0,
            scroll: UniformListScrollHandle::new(),
            _search_sub: None,
        }
    }
}

#[derive(Clone, Default)]
struct ListState {
    selected: Option<usize>,
}

fn ensure_search_input(ui: &Entity<PickerState>, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    if let Some(existing) = ui.read(cx).search.clone() {
        return existing;
    }
    let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search columns..."));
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

fn filter_choices(choices: &[ColumnChoice], query: &str) -> Vec<ColumnChoice> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return choices.to_vec();
    }
    choices.iter().filter(|c| c.name.to_ascii_lowercase().contains(&needle)).cloned().collect()
}

fn pick_row(
    ui: &Entity<PickerState>,
    search: &Option<Entity<InputState>>,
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
}

fn handle_picker_keys(
    ev: &KeyDownEvent,
    ui: &Entity<PickerState>,
    filtered_len: usize,
    on_pick: &PickIndex,
    search: &Option<Entity<InputState>>,
    window: &mut Window,
    cx: &mut App,
) {
    let key = ev.keystroke.key.as_str();
    let is_open = ui.read(cx).open;
    if !is_open {
        if matches!(key, "enter" | "space" | "down") {
            ui.update(cx, |u, cx| {
                u.open = true;
                if filtered_len > 0 {
                    u.highlight = u.highlight.filter(|&i| i < filtered_len).or(Some(0));
                }
                cx.notify();
            });
            cx.stop_propagation();
        }
        return;
    }
    match key {
        "escape" => {
            pick_row(ui, search, window, cx);
            cx.stop_propagation();
        }
        "down" if filtered_len > 0 => {
            ui.update(cx, |u, cx| {
                let next = u.highlight.map_or(0, |i| (i + 1).min(filtered_len - 1));
                u.highlight = Some(next);
                u.hovered_row = None;
                u.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
                cx.notify();
            });
            cx.stop_propagation();
        }
        "up" if filtered_len > 0 => {
            ui.update(cx, |u, cx| {
                let prev = u.highlight.map_or(filtered_len - 1, |i| i.saturating_sub(1));
                u.highlight = Some(prev);
                u.hovered_row = None;
                u.scroll.scroll_to_item(prev, ScrollStrategy::Nearest);
                cx.notify();
            });
            cx.stop_propagation();
        }
        "enter" if filtered_len > 0 => {
            let ix = ui.read(cx).highlight.or(ui.read(cx).hovered_row).unwrap_or(0);
            if ix < filtered_len {
                on_pick(ix, window, cx);
                pick_row(ui, search, window, cx);
                cx.stop_propagation();
            }
        }
        _ => {}
    }
}

/// Core scrollable, searchable drop-down styled with Lace's `ComboBox` rules.
#[allow(clippy::too_many_arguments)]
fn dropdown_impl(
    id: String,
    face_label: String,
    placeholder: &str,
    choices: Option<&[ColumnChoice]>,
    selected_name: Option<&str>,
    missing_tip: Option<String>,
    disabled: bool,
    k: f32,
    on_pick_name: PickName,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let elem_id = ElementId::Name(SharedString::from(id.clone()));
    let ui = window.use_keyed_state(child_id(&elem_id, "col-ui"), cx, |_, _| PickerState::default());
    let focus = window.use_keyed_state(child_id(&elem_id, "col-focus"), cx, |_, cx| cx.focus_handle());
    let focus_handle = focus.read(cx).clone();
    let style = cx.lace().clone();
    let h = style.control_height * k.max(0.25);
    let row_h = (style.control_height - 2.0) * k.max(0.25);
    let open = ui.read(cx).open && !disabled;
    let query = ui.read(cx).query.clone();

    let s = State { disabled, focused: focus_handle.is_focused(window), ..State::NORMAL };
    let face = rules::button_face(&style, s, ButtonKind::Normal);
    let danger = cx.theme().danger;
    let muted = cx.theme().muted_foreground;
    let is_missing = missing_tip.is_some();
    let glyph = rules::combo_glyph(&style, s, &face);

    let is_empty = face_label.is_empty();
    let label_text = if is_empty { placeholder.to_string() } else { face_label };
    let text_color = if is_missing {
        danger
    } else if is_empty {
        muted
    } else {
        hsla(face.text)
    };

    let measure = ui.clone();
    let filtered: Vec<ColumnChoice> = choices.map(|c| filter_choices(c, &query)).unwrap_or_default();
    let filtered_for_pick = filtered.clone();
    let on_pick_idx: PickIndex = Rc::new(move |ix, window, cx| {
        if let Some(col) = filtered_for_pick.get(ix) {
            on_pick_name(col.name.clone(), window, cx);
        }
    });

    let search_entity = if open && choices.is_some_and(|c| !c.is_empty()) {
        Some(ensure_search_input(&ui, window, cx))
    } else {
        ui.read(cx).search.clone()
    };

    let trigger = div()
        .id(elem_id.clone())
        .size_full()
        .flex()
        .items_center()
        .pl(px(6.0 * k))
        .text_size(px(style.font_size * k))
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
        .child(div().w(px(18.0 * k)).h_full().flex_none().child(glyph::painter(move |b, window, _| {
            glyph::paint_chevron_at(window, b, Dir::Down, hsla(glyph), 7.0, k)
        })))
        .child(
            canvas(
                move |bounds, _, cx| {
                    let w = f32::from(bounds.size.width);
                    measure.update(cx, |u, _| u.width = w);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
    let trigger = apply_face(trigger, &face, &style, style.control_radius);
    let trigger = if let Some(tip) = missing_tip {
        trigger.border_1().border_color(danger).text_color(danger).hint(tip)
    } else {
        trigger
    };

    let toggle_ui = ui.clone();
    let search_focus = search_entity.clone();
    let has_choices = choices.is_some_and(|c| !c.is_empty());
    let trigger = if disabled {
        trigger
    } else {
        trigger.cursor_pointer().on_click(move |_, window, cx| {
            let will_open = !toggle_ui.read(cx).open;
            toggle_ui.update(cx, |u, cx| {
                u.open = will_open;
                if will_open && has_choices {
                    u.highlight = u.highlight.or(Some(0));
                }
                cx.notify();
            });
            if will_open && let Some(sf) = &search_focus {
                let fh = sf.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
        })
    };

    let trigger_key_ui = ui.clone();
    let trigger_key_pick = on_pick_idx.clone();
    let trigger_key_search = search_entity.clone();
    let filtered_len = filtered.len();
    let trigger = trigger.on_key_down(move |ev, window, cx| {
        if !disabled {
            handle_picker_keys(
                ev,
                &trigger_key_ui,
                filtered_len,
                &trigger_key_pick,
                &trigger_key_search,
                window,
                cx,
            );
        }
    });

    let popup: Option<AnyElement> = open.then(|| {
        let width = ui.read(cx).width.max(160.0 * k);
        let hovered_row = ui.read(cx).hovered_row;
        let highlight = ui.read(cx).highlight;
        let scroll = ui.read(cx).scroll.clone();
        let close = ui.clone();
        let close_search = search_entity.clone();

        let body: AnyElement = match choices {
            None => div()
                .px(px(8.0 * k))
                .py(px(6.0 * k))
                .text_size(px(style.font_size * k))
                .text_color(muted)
                .debug_selector(sel(format!("{id}:empty")))
                .child(NO_TABLE_MSG)
                .into_any_element(),
            Some([]) => div()
                .px(px(8.0 * k))
                .py(px(6.0 * k))
                .text_size(px(style.font_size * k))
                .text_color(muted)
                .debug_selector(sel(format!("{id}:empty")))
                .child(EMPTY_TABLE_MSG)
                .into_any_element(),
            Some(_) => {
                let mut col_box = div().flex().flex_col().gap(px(2.0 * k));
                if let Some(search) = &search_entity {
                    col_box = col_box.child(
                        div()
                            .px(px(4.0 * k))
                            .pt(px(2.0 * k))
                            .debug_selector(sel(format!("{id}:search")))
                            .child(Input::new(search).xsmall()),
                    );
                }
                if filtered.is_empty() {
                    col_box = col_box.child(
                        div()
                            .px(px(8.0 * k))
                            .py(px(6.0 * k))
                            .text_size(px(style.font_size * k))
                            .text_color(muted)
                            .child(NO_MATCH_MSG),
                    );
                } else {
                    let count = filtered.len();
                    let list_h = (count.min(MAX_VISIBLE_ROWS) as f32) * row_h;
                    let selected_name = selected_name.map(str::to_string);
                    let list_items = filtered.clone();
                    let list_ui = ui.clone();
                    let list_search = search_entity.clone();
                    let list_pick = on_pick_idx.clone();
                    let list_style = style.clone();
                    let list_id = ElementId::Name(SharedString::from(format!("{id}:list")));
                    let row_prefix = id.clone();

                    let list = uniform_list(list_id, count, move |range, _, _| {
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
                                let pick = list_pick.clone();
                                let dtype_color =
                                    if is_active { hsla(row_text).opacity(0.75) } else { muted };
                                div()
                                    .id(SharedString::from(format!("{row_prefix}:row:{i}")))
                                    .h(px(row_h))
                                    .mx(px(3.0 * k))
                                    .px(px(6.0 * k))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0 * k))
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
                                                .text_size(px((list_style.font_size - 1.5).max(8.0) * k))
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
                                        pick(i, window, cx);
                                        pick_row(&pick_ui, &pick_search, window, cx);
                                    })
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

        let popup_key_ui = ui.clone();
        let popup_key_pick = on_pick_idx.clone();
        let popup_key_search = search_entity.clone();
        let popup_panel = lace_widgets::controls::container::popup_panel(&style)
            .occlude()
            .mt(px(h + 2.0 * k))
            .min_w(px(width))
            .max_w(px((width * 1.8).max(320.0 * k)))
            .text_size(px(style.font_size * k))
            .debug_selector(sel(format!("{id}:popup")))
            .child(body)
            .on_key_down(move |ev, window, cx| {
                handle_picker_keys(
                    ev,
                    &popup_key_ui,
                    filtered_len,
                    &popup_key_pick,
                    &popup_key_search,
                    window,
                    cx,
                );
            })
            .on_mouse_down_out(move |_, window, cx| {
                pick_row(&close, &close_search, window, cx);
            });

        deferred(anchored().snap_to_window_with_margin(px(8.0)).child(popup_panel))
            .with_priority(1)
            .into_any_element()
    });

    trigger.when_some(popup, |d, p| d.child(p)).into_any_element()
}

/// Single-column chooser for a `text` control carrying `columns_of`.
pub(crate) fn column_combo(
    emit: &Emitter,
    target: FieldRef<'_>,
    id: String,
    k: f32,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let f = target.f;
    let current = input_text(f);
    let missing_tip = f.missing_column_message(&current);
    let (emit, u, field) = (emit.clone(), target.uid.to_string(), f.clone());
    let on_pick: PickName = Rc::new(move |name, _, cx| {
        emit.emit(
            InspectorCommand::SetParam { uid: u.clone(), field: field.clone(), value: json!(name) },
            cx,
        );
    });
    dropdown_impl(
        id,
        current.clone(),
        CHOOSE_PLACEHOLDER,
        f.column_choices.as_deref(),
        (!current.is_empty()).then_some(current.as_str()),
        missing_tip,
        !f.enabled,
        k,
        on_pick,
        window,
        cx,
    )
}

/// Multi-column chooser for a `list` control carrying `columns_of`.
pub(crate) fn column_list_box(
    emit: &Emitter,
    target: FieldRef<'_>,
    tall: TallBox,
    k: f32,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let f = target.f;
    let chosen = list_items(&f.value);
    let elem_id = ElementId::Name(SharedString::from(tall.id.clone()));
    let state = window.use_keyed_state(child_id(&elem_id, "list-state"), cx, |_, _| ListState::default());
    let selected = state.read(cx).selected.filter(|&i| i < chosen.len());
    let style = cx.lace().clone();
    let row_h = (style.control_height - 2.0) * k.max(0.25);
    let danger = cx.theme().danger;
    let muted = cx.theme().muted_foreground;

    let remaining: Option<Vec<ColumnChoice>> = f.column_choices.as_ref().map(|cols| {
        cols.iter().filter(|c| !chosen.iter().any(|picked| picked == &c.name)).cloned().collect()
    });
    let remaining_names: Vec<String> =
        remaining.as_ref().map(|cols| cols.iter().map(|c| c.name.clone()).collect()).unwrap_or_default();

    let (fill, line) = rules::popup(&style, State::NORMAL);
    let mut items_col = div()
        .id(SharedString::from(format!("{}:scroll", tall.id)))
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .bg(hsla(fill))
        .border_1()
        .border_color(hsla(line))
        .rounded(px(style.control_radius))
        .py(px(2.0 * k))
        .debug_selector(sel(format!("{}:items", tall.id)));

    if chosen.is_empty() {
        let msg = if f.column_choices.is_none() { NO_TABLE_MSG } else { "No columns selected." };
        items_col = items_col.child(
            div()
                .px(px(6.0 * k))
                .py(px(4.0 * k))
                .text_size(px(style.font_size * k))
                .text_color(muted)
                .child(msg),
        );
    } else {
        for (i, name) in chosen.iter().enumerate() {
            let is_sel = selected == Some(i);
            let missing_tip = f.missing_column_message(name);
            let is_missing = missing_tip.is_some();
            let dtype = f
                .column_choices
                .as_deref()
                .and_then(|cols| cols.iter().find(|c| c.name == *name))
                .map(|c| c.dtype.clone())
                .unwrap_or_default();
            let row_state = State { selected: is_sel, ..State::NORMAL };
            let (row_fill, row_text) = rules::menu_item(&style, row_state);
            let fg = if is_missing { danger } else { hsla(row_text) };
            let st_click = state.clone();
            let mut row = div()
                .id(SharedString::from(format!("{}:item:{i}", tall.id)))
                .h(px(row_h))
                .mx(px(2.0 * k))
                .px(px(6.0 * k))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0 * k))
                .rounded(px(style.control_radius))
                .text_size(px(style.font_size * k))
                .text_color(fg)
                .when_some(row_fill, |d, f| d.bg(hsla(f)))
                .when(is_missing, |d| d.border_1().border_color(danger))
                .cursor_pointer()
                .debug_selector(sel(format!("{}:item:{i}", tall.id)))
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
                            .text_size(px((style.font_size - 1.5).max(8.0) * k))
                            .text_color(if is_sel { hsla(row_text).opacity(0.75) } else { muted })
                            .child(SharedString::from(dtype)),
                    )
                })
                .on_click(move |_, _, cx| {
                    st_click.update(cx, |s, cx| {
                        s.selected = Some(i);
                        cx.notify();
                    });
                });
            if let Some(tip) = missing_tip {
                row = row.hint(tip);
            }
            items_col = items_col.child(row);
        }
    }

    let can_edit = f.name.is_some() && f.enabled;
    let mut outer = div()
        .w_full()
        .h(tall.height)
        .flex()
        .flex_col()
        .gap_1()
        .debug_selector(sel(tall.id.clone()))
        .child(items_col);

    if !can_edit {
        return outer.into_any_element();
    }

    // Add drop-down (only unchosen columns).
    let (emit_add, u_add, f_add, chosen_add, st_add) =
        (emit.clone(), target.uid.to_string(), f.clone(), chosen.clone(), state.clone());
    let on_add: PickName = Rc::new(move |name, _, cx| {
        if chosen_add.iter().any(|c| c == &name) {
            return;
        }
        let mut next = chosen_add.clone();
        next.push(name);
        let idx = next.len() - 1;
        st_add.update(cx, |s, cx| {
            s.selected = Some(idx);
            cx.notify();
        });
        emit_add.emit(
            InspectorCommand::SetParam { uid: u_add.clone(), field: f_add.clone(), value: json!(next) },
            cx,
        );
    });
    let add_combo = dropdown_impl(
        format!("{}:add-combo", tall.id),
        String::new(),
        "Add column...",
        remaining.as_deref(),
        None,
        None,
        false,
        k,
        on_add,
        window,
        cx,
    );

    let btn_h = gpui_kit::rems(1.5 * k.max(0.5));
    let btn = |slug: &str, label: &str, disabled: bool, on_click: Box<dyn Fn(&mut App) + 'static>| {
        let id = format!("{}:{slug}", tall.id);
        let button = ToolButton::new(ElementId::Name(SharedString::from(id.clone())), label.to_string())
            .disabled(disabled)
            .on_click(move |_, cx| on_click(cx));
        div().flex_none().debug_selector(sel(id)).child(button).into_any_element()
    };

    let (emit_all, u_all, f_all, chosen_all, rem_all) =
        (emit.clone(), target.uid.to_string(), f.clone(), chosen.clone(), remaining_names.clone());
    let add_all_btn = btn(
        "add-all",
        "Add all",
        rem_all.is_empty(),
        Box::new(move |cx| {
            let mut next = chosen_all.clone();
            next.extend(rem_all.iter().cloned());
            emit_all.emit(
                InspectorCommand::SetParam { uid: u_all.clone(), field: f_all.clone(), value: json!(next) },
                cx,
            );
        }),
    );

    let (emit_rm, u_rm, f_rm, chosen_rm, st_rm) =
        (emit.clone(), target.uid.to_string(), f.clone(), chosen.clone(), state.clone());
    let rm_btn = btn(
        "remove",
        "\u{2212}",
        selected.is_none(),
        Box::new(move |cx| {
            let Some(i) = selected else { return };
            let mut next = chosen_rm.clone();
            next.remove(i);
            st_rm.update(cx, |s, cx| {
                s.selected = (!next.is_empty()).then(|| i.min(next.len() - 1));
                cx.notify();
            });
            emit_rm.emit(
                InspectorCommand::SetParam { uid: u_rm.clone(), field: f_rm.clone(), value: json!(next) },
                cx,
            );
        }),
    );

    let (emit_up, u_up, f_up, chosen_up, st_up) =
        (emit.clone(), target.uid.to_string(), f.clone(), chosen.clone(), state.clone());
    let up_btn = btn(
        "up",
        "\u{2191}",
        selected.is_none_or(|i| i == 0),
        Box::new(move |cx| {
            let Some(i) = selected.filter(|&i| i > 0) else { return };
            let mut next = chosen_up.clone();
            next.swap(i, i - 1);
            st_up.update(cx, |s, cx| {
                s.selected = Some(i - 1);
                cx.notify();
            });
            emit_up.emit(
                InspectorCommand::SetParam { uid: u_up.clone(), field: f_up.clone(), value: json!(next) },
                cx,
            );
        }),
    );

    let (emit_dn, u_dn, f_dn, chosen_dn, st_dn) =
        (emit.clone(), target.uid.to_string(), f.clone(), chosen.clone(), state.clone());
    let dn_btn = btn(
        "down",
        "\u{2193}",
        selected.is_none_or(|i| i + 1 >= chosen.len()),
        Box::new(move |cx| {
            let Some(i) = selected.filter(|&i| i + 1 < chosen_dn.len()) else { return };
            let mut next = chosen_dn.clone();
            next.swap(i, i + 1);
            st_dn.update(cx, |s, cx| {
                s.selected = Some(i + 1);
                cx.notify();
            });
            emit_dn.emit(
                InspectorCommand::SetParam { uid: u_dn.clone(), field: f_dn.clone(), value: json!(next) },
                cx,
            );
        }),
    );

    let controls = div()
        .flex()
        .gap_1()
        .items_center()
        .child(div().flex_1().min_w_0().h(btn_h).child(add_combo))
        .child(add_all_btn)
        .child(rm_btn)
        .child(up_btn)
        .child(dn_btn);

    outer = outer.child(controls);
    outer.into_any_element()
}

// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The icons on Weave's buttons, in the theme's colours.
//!
//! Which icon a button has and what its colour means is `weave-component`'s
//! ([`weave_view::component::buttons`]); here a meaning becomes a colour. "Danger" is the
//! red the theme itself uses for errors, moved lighter or darker only as far as
//! it takes to stand out from the button it is drawn on.

use gpui_kit::{AnyElement, App, Hsla, IntoElement, RenderOnce, SharedString, Styled as _, Window};
use lace_gpui::color::Rgba;
use lace_widgets::controls::PushButton;
use lace_widgets::style::rules::{self, ButtonKind};
use lace_widgets::style::{paint, tones};
use lace_widgets::{ActiveStyle as _, LaceStyle, State};
use weave_view::component::buttons::{self, Tone};

use crate::column_picker::OnceEl;
use crate::{hsla, icons};

/// A button's icon and what its colour says.
#[derive(Clone, Copy)]
pub(crate) struct ButtonIcon {
    svg: &'static [u8],
    tone: Tone,
}

impl ButtonIcon {
    /// The widget icon *stem* in *tone*; `None` for a stem Weave does not have.
    pub(crate) fn new(stem: &str, tone: Tone) -> Option<ButtonIcon> {
        Some(ButtonIcon { svg: icons::widget_icon(stem)?, tone })
    }

    /// The icon a button labelled *label* gets by itself, or for
    /// `icon:<stem>` that icon in the label's colour.
    pub(crate) fn of_label(label: &str) -> Option<ButtonIcon> {
        match label.strip_prefix("icon:") {
            Some(stem) => ButtonIcon::new(stem, Tone::Neutral),
            None => buttons::of_label(label, false).and_then(|b| ButtonIcon::new(b.icon, b.tone)),
        }
    }

    /// The icon of action *f*: the one it names, else its label's.
    pub(crate) fn of_action(f: &weave_view::form::Field) -> Option<ButtonIcon> {
        let (stem, tone) = f.button_look()?;
        ButtonIcon::new(&stem, tone)
    }

    /// The icon, on a button whose text is *ink*. It grows with the font size
    /// and the zoom it is drawn at, as the text beside it does.
    pub(crate) fn draw(self, ink: Hsla) -> AnyElement {
        OnceEl::new(Glyph { icon: self, ink }).into_any_element()
    }
}

/// *button* labelled *label*, the one a dialog's Enter key presses: filled
/// with the accent, which its icon's own colour would not go with.
pub(crate) fn primary_button(id: impl Into<SharedString>, label: &str) -> PushButton {
    let icon = ButtonIcon::of_label(label).map(|i| ButtonIcon { tone: Tone::Neutral, ..i });
    crate::lace_button_with(id, label, icon).default_button()
}

/// The colour *tone* has on a button in *style*; `None`: the text's.
pub fn tone_ink(style: &LaceStyle, tone: Tone, disabled: bool) -> Option<Rgba> {
    let tone = match tone {
        Tone::Neutral => return None,
        Tone::Success => tones::Tone::Success,
        Tone::Warning => tones::Tone::Warning,
        Tone::Danger => tones::Tone::Danger,
        Tone::Info => tones::Tone::Info,
        Tone::Accent => tones::Tone::Accent,
    };
    let s = State::NORMAL.with_disabled(disabled);
    let face = rules::button_face(style, s, ButtonKind::Normal);
    let colour = tones::tone_color(style, s, tone);
    Some(paint::legible(style, s, colour, style.ui_ratio(), face.fill))
}

/// An icon that picks its colour when it is laid out: only then is the style
/// the one of the place it is in.
struct Glyph {
    icon: ButtonIcon,
    ink: Hsla,
}

impl RenderOnce for Glyph {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = cx.lace();
        // The button hands its text's colour, which says whether it is disabled.
        let faded = hsla(style.disabled.button_text);
        let disabled = self.ink == faded && faded != hsla(style.active.button_text);
        let colour = tone_ink(style, self.icon.tone, disabled).map_or(self.ink, hsla);
        gpui_kit::svg()
            .data(self.icon.svg)
            .flex_none()
            .size(gpui_kit::rems(crate::BUTTON_ICON / 16.0))
            .text_color(colour)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lace_gpui::color::{contrast_ratio, to_oklch};

    fn styles() -> Vec<LaceStyle> {
        lace_gpui::themes::ALL
            .iter()
            .flat_map(|spec| {
                let mut style = LaceStyle::new(spec, &lace_gpui::engine::build(spec));
                let plain = style.clone();
                style.modern_look = !style.modern_look;
                [plain, style]
            })
            .collect()
    }

    #[test]
    fn every_known_button_has_its_icon() {
        for list in [buttons::BUTTONS, buttons::ICON_BUTTONS] {
            for b in list.iter().flat_map(|c| c.buttons) {
                assert!(icons::widget_icon(b.icon).is_some(), "{}: no widget icon {}", b.label, b.icon);
            }
        }
        assert!(ButtonIcon::of_label("Save").is_some_and(|i| i.tone == Tone::Success));
        assert!(ButtonIcon::of_label("icon:lock").is_some_and(|i| i.tone == Tone::Neutral));
        assert!(ButtonIcon::of_label("My own").is_none());
    }

    #[test]
    fn a_tone_stands_out_from_the_button_in_every_theme() {
        for style in styles() {
            let face = rules::button_face(&style, State::NORMAL, ButtonKind::Normal).fill.expect("a face");
            for (name, tone) in Tone::ALL {
                let Some(ink) = tone_ink(&style, tone, false) else { continue };
                let ratio = contrast_ratio(ink, face);
                assert!(ratio >= 2.99, "{} {name}: {ratio:.2}", style.name);
            }
        }
    }

    #[test]
    fn red_yellow_green_and_blue_stay_apart_in_every_theme() {
        let tones = [Tone::Danger, Tone::Warning, Tone::Success, Tone::Info];
        for style in styles() {
            let lab = tones.map(|t| {
                let (l, c, h) = to_oklch(tone_ink(&style, t, false).expect("a colour"));
                (l, c * h.to_radians().cos(), c * h.to_radians().sin())
            });
            for i in 0..4 {
                for j in 0..i {
                    let (a, b) = (lab[i], lab[j]);
                    let d = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) + (a.2 - b.2).powi(2)).sqrt();
                    assert!(d > 0.05, "{}: {:?} and {:?} are {d:.3} apart", style.name, tones[i], tones[j]);
                }
            }
        }
    }
}

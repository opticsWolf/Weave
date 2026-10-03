# Lace 0.8.2 Basic Themes in Weave — Implementation Plan

Status: **implemented** — Weave's built-in themes are the 16 Lace basics
(`THEMES == BASIC_THEMES`); the hand-written `dark` / `light` / `midnight` /
`warm` are gone (`warm` → `mocha` for a persisted choice), the dock bridge
applies Lace's theme of the same name, and code-syntax / plot colours are
derived from the same palettes.

## 1. Goal

Move Weave onto Lace 0.8.2's *Basics* and *Basics Neo* theme families:

1. Weave carries all 8 Lace basic palettes — `midnight`, `dark`, `mocha`,
   `slate`, `caramel`, `neutral`, `cream`, `light` — plus their `*_neo`
   twins: **16 Weave themes**, one per Lace basic theme, same names.
2. The existing Weave themes are replaced by (or become) their Lace
   counterparts: `dark`, `light`, `midnight` are re-derived from the Lace
   palettes; `warm` is dropped, `mocha` is its successor (Lace did the same).
3. Node *geometry* is unified into exactly two presets, mirroring Lace's two
   chassis:
   - **Basic** — the classic 4px chassis: tight radii, thin lines, small ports.
   - **Neo** — the 10px card chassis: round cards, heavier lines, big ports.
   A theme is `palette × geometry`; no theme carries its own ad-hoc radii,
   widths or port sizes any more (today `midnight` does).
4. Node bodies are **solid** (no body gradient); node **headers keep their
   gradient** (and the header bottom line).
5. Line thicknesses and port sizes differ between the two geometries.
6. The dock chrome (Lace) and the canvas (Weave) switch together, and
   `mocha` in Weave means `mocha` in Lace — no more derived `weave_*` specs.

## 2. Where things stand today

| Piece | File | Today |
|---|---|---|
| Base values | `weave/themes/core_theme.py` | `BASE_DEFAULTS` + per-category schema dataclasses (`NodeStyleSchema`, `PortStyleSchema`, …) |
| Themes | `weave/themes/custom_theme.py` | `THEMES = {dark: {}, light, midnight, warm}` — hand-written overrides, each with its own geometry quirks, midnight carries a 200-entry trace palette |
| Apply | `weave/themes/styles.py` `StyleManager.apply_theme` | reset to defaults → apply `THEMES[name]` → apply custom-category overrides (`style_registry`) → broadcast → `theme_changed` |
| Dock chrome | `weave/themes/lace_themes.py` | *Weave → Lace*: derives a `ThemeSpec` from each Weave theme, registers it as `weave_<name>` in a "Weave" group, `LaceThemeBridge` applies `weave_<name>` on `theme_changed` |
| Qt palette | `weave/themes/theme_bridge.py`, `palette_bridge.py` | derives QPalette from the canvas/node colours |
| Custom categories | `library/code/widgets/code_syntax/styles.py`, `library/pyqt_theme_plot.py` | per-theme overrides keyed by the Weave theme name (`dark`, `light`, `midnight`, `warm`); an unknown name falls back to the category defaults (dark) |

Lace 0.8.2 (`lace/dock_custom_theme.py`):

- `_BASIC_PALETTES`: 8 palettes, each `base`, `surface`, `border`, `accent`,
  `text`, optional `is_light`, `title_mode`, `title_bg`, `keep_tint`.
- `_BASIC_CLASSIC` (4px) and `_BASIC_NEO` (10px) geometry dicts.
- `THEME_SPECS[name]` / `THEME_SPECS[name + "_neo"]`, grouped as
  `"Basics"` / `"Basics Neo"` in `THEME_GROUPS`.
- The classic spec's `border` has alpha 0 (classic draws no inactive edge);
  the neo spec keeps the real border colour. Weave reads the palette from the
  **neo** spec so it always gets the opaque border.

## 3. Design

### 3.1 Single source of truth: Lace's specs

Weave does **not** copy the 8 palettes. A new module
`weave/themes/basic_themes.py` reads them from `lace.dock_custom_theme.THEME_SPECS`
at import time, so a palette tweak in Lace flows into Weave on the next
lace-dock bump. (`_BASIC_PALETTES` is private in Lace; the public
`THEME_SPECS[...]` fields carry the same values, which is what we read.)

```
basic_themes.py
  BASIC_NAMES          = ("midnight", "dark", "mocha", "slate",
                          "caramel", "neutral", "cream", "light")
  GEOMETRY_BASIC       : Dict[StyleCategory, Dict[str, Any]]
  GEOMETRY_NEO         : Dict[StyleCategory, Dict[str, Any]]
  palette_of(name)     -> Palette   (base, surface, border, accent, text, is_light, title_bg)
  build_theme(name, geometry) -> Dict[StyleCategory, Dict[str, Any]]
  BASIC_THEMES         : Dict[str, Dict[StyleCategory, ...]]   # 16 entries
```

`custom_theme.THEMES` becomes `BASIC_THEMES` (final stage) — the name stays
because `StyleManager`, `lace_themes` and tests import it.

### 3.2 Palette → Weave colour mapping

| Weave key | Source |
|---|---|
| CANVAS `bg_color` | `base` |
| CANVAS `grid_color` | `base` moved toward `text` until 1.335:1 contrast (`GRID_CONTRAST`, as Weave's original dark theme had 1.34) — Lace's `border` sits only 1.07–1.2:1 off the base, too faint for the dots |
| NODE `body_bg` | `surface` |
| NODE `outline_color` | `border` (used when a node opts out of the header-derived outline) |
| NODE `body_text_color` | `text` |
| NODE `title_text_color` | near-white on **every** theme (`TITLE_INK`): all eight Lace accents are mid-dark, light grounds included; hue still follows the header (`title_text_color_from_header`) |
| NODE `header_bg` | the palette's first colour (≈ `accent`) |
| NODE `header_color_palette` | 12 hues rotated from `accent` at the accent's own saturation / value; mocha blends 50 % toward the former warm theme's headers (`_WARM_BLEND`); each colour then darkened until the title ink reaches 3:1 contrast (a yellow at the accent's value is far lighter than the accent) |
| TRACE `trace_color_palette` | `BASE_DEFAULTS`' type colours; mocha keeps each type's hue and blends saturation / value 50 % toward warm's; saturation lifted ×1.3 on slate / caramel and ×1.15 on neutral / cream / light (`_TRACE_VIVID`); on light grounds a colour that can stand off the canvas lighter goes to full value (≥ 1.4:1, keeps slate's yellows yellow), any other is darkened to ≥ 1.8:1 |
| header / trace tone by geometry | Neo: saturation ×1.12, value ×1.03. Basic: saturation capped at 1/1.12, so even a fully saturated palette (Lace `dark`) is a notch calmer than its neo twin |
| NODE `sel_border_color` | `accent`, lifted on dark / deepened on light |
| NODE `hover_glow_color` | `text` at reduced alpha |
| NODE `resize_handle_*` | `surface` moved toward `text` until the grip, after its 25 % tint toward the node's live outline (`resize_handle_tint_*`), stands off the body and every header-derived outline: rest 3.5 / 1.6:1 (4.2 on light bodies, `GRIP_REST_LIGHT`), hover 5.0 / 1.3:1 and ≥ 1.25× rest (`GRIP_REST`, `GRIP_HOVER`); where no step reaches both (mid-light bodies against dark outlines) the first step that reaches the body target — never a jump past the outline to the text colour. Outline derivation (−25 L / −25 S) is pinned in `_SHARED` |
| NODE `minimize_btn_*` | `text` at three alphas |
| PORT `inner_color` | `base` |
| PORT `label_color` | `text` mixed 20 % toward `surface` |
| PORT `label_connected_color_shift` | +40 dark / −40 light |
| TRACE `outline_color` / `shadow_color` | black at low alpha (lower on light) |
| TRACE `drag_color` | `text` |
| MINIMAP `bg_color` | `surface` @ 200 |
| MINIMAP `border_color` | `border` |
| MINIMAP `node_color` | `border` lifted toward `text` |
| MINIMAP `lens_*` | `accent` at 40 / 110 alpha |
| MINIMAP `text_color` / `active_icon_color` | `text` mixed toward `surface` |
| MINIMAP `snap_color` | `accent` @ 140 |

Light themes (`slate`, `caramel`, `neutral`, `cream`, `light`) flip the
signs of the highlight shifts (`hl_title_bright`, `header_bottom_line_shift`,
`port.highlight`) the way today's `light` theme does.

### 3.3 The two geometries

Both: **`body_gradient_enabled = False`** (solid body),
**`header_gradient_enabled = True`**, header bottom line on.

| Key | Basic (4px) | Neo (10px) | Why |
|---|---|---|---|
| NODE `radius` | 4 | 10 | Lace `corner_radius` |
| NODE `border_width` | 1.0 | 2.0 | classic is hairline, neo is a card rim |
| NODE `header_height` | 24 | 28 | neo's 32px dock title bar, scaled to node size |
| NODE `header_gradient_shift` | −12 | −22 | neo gets the stronger header sweep |
| NODE `header_bottom_line_width` | 2.0 | 3.0 | |
| NODE `sel_border_width` / `offset` | 1.5 / 2.0 | 2.0 / 3.0 | |
| NODE `sel_glow_width` | 6 | 10 | |
| NODE `hover_glow_width` | 4 | 7 | |
| NODE `shadow_offset` / `blur_radius` | 2 / 5 | 4 / 10 | the card floats a little higher |
| NODE `resize_handle_radius` / `width` | 4 / 2.0 | 10 / 3.0 | handle arc follows the corner |
| NODE `resize_handle_offset` / `extend` | −4·√2 / 8 | −14 / 3 | basic: arc concentric with the body corner, long legs so the grip isn't a speck; neo: ≈ −(radius + 4) |
| NODE `connection_thickness` | 2 | 3 | |
| PORT `radius` | 8 | 9 | Basic keeps the dark theme's port size |
| PORT `inner_radius` | 4 | 5 | |
| PORT `offset` | 1 | 3 | |
| TRACE `width` | 2.0 | 3.5 | |
| TRACE `outline_width` | 0.75 | 1.25 | |
| TRACE `drag_width` | 1.5 | 2.5 | |
| TRACE `connection_type` | `bezier` | `bezier` | stays a workspace preference |
| MINIMAP `corner_radius` / `border_width` | 4 / 1.0 | 10 / 1.5 | |
| MINIMAP `lens_corner_radius` / `node_radius` | 2 / 1.0 | 4 / 3.0 | |

Values that do not differ (fonts, spacing, animation timings, pulse
waveform, state visuals) stay in `BASE_DEFAULTS` and are not repeated.

### 3.4 Dock chrome: Weave name == Lace name

`lace_themes.py` is reversed:

- `derive_lace_spec`, `register_weave_lace_themes`, the "Weave" theme group
  and the `weave_` prefix go away (the final stage deletes them; the preview
  stage only adds a native-name path).
- `LaceThemeBridge.apply_for_weave_theme(name)` applies Lace's own `name`
  when it is a Lace preset — `mocha` → Lace `mocha`, `mocha_neo` → Lace
  `mocha_neo`.
- `lace_theme_name()` becomes the identity for basics.

### 3.5 Custom style categories

`code_syntax/styles.py` and `pyqt_theme_plot.py` key their overrides by
Weave theme name. Final stage: derive both from the same palette
(`bg_color`=`surface`, `fg_color`=`text`, selection=`accent` @ 160, …) with
one helper per category, generating an entry for all 16 names, so a new
Lace palette needs no hand edits here either. Syntax token colours stay
hand-tuned in two sets (dark / light) chosen by `is_light`.

### 3.6 Menus

The canvas theme submenu (`canvas/menu_submenus.py`) lists
`StyleManager.available_themes` flat. Final stage: two sections,
"Basics" and "Basics Neo", in Lace's dark → light order (taken from
`THEME_GROUPS`), so the canvas menu and the Lace theme menu read the same.

### 3.6a Widget style: LaceStyle instead of Fusion (done, lace-dock 0.8.4)

Weave used to install Qt's Fusion (`AppThemeBridge`, app-wide) and hand
node widgets a cached Fusion (`theme_mixin.get_proxy_style`). Both now
install Lace's **LaceStyle** — a flat, vector-drawn `QProxyStyle` over
Fusion (Lace `docs/theming_and_geometry.md` §12), which Lace recommends for
widgets embedded in a `QGraphicsView`: vector paths stay sharp at any zoom.

- `weave/themes/widget_style.py`: `create_widget_style(parent)` makes a
  LaceStyle carrying the active dock theme's CORE tokens (`control_radius`,
  `scrollbar`, `contrast`, `focus_width`, `outline_strength`,
  `field_outline`, `splitter_length`) and keeps every style it made in step
  through one subscriber on Lace's style manager — so the knobs follow a
  theme switch with or without a `DockManager`.
- `AppThemeBridge`: `APP_WIDGET_STYLE = "lace"`; any other value is still
  a Qt style name (`"Fusion"`), `""` still skips.
- `get_proxy_style()`: `PROXY_WIDGET_STYLE = "lace"`; the shared style is
  parented to the `QApplication`.
- Qt never propagates `setStyle` to children, and node containers carry
  scoped stylesheets, so a node's leaf widgets paint with the **app**
  style. LaceStyle therefore reaches them through `AppThemeBridge`; a host
  that skips that bridge keeps its own app style inside nodes (unchanged
  from the Fusion days).
- `DockManager` keeps its default (`app_style=None`): the app style is
  Weave's choice, made by `AppThemeBridge`.

### 3.7 Default theme and persisted names

- `_DEFAULT_THEME` stays `"dark"` (Lace's `"default"` is also dark).
- A persisted `warm` is mapped to `mocha` once in `restore_theme()`
  (back-compat is not a goal, but the one-line alias avoids a confusing
  fallback on first launch).

## 4. Stages

Stages 0–3 are done; stage 4's screenshot sheets were checked (16 themes,
basic beside neo). Notes from the implementation:

- Surface roles (`Base`, `AlternateBase`, `Button`, `Light`, `Mid`,
  `Dark`, `Shadow`) come from the Lace theme's `PANEL` tokens, so node
  widgets match Lace panels; `_light_role` is only the fallback for a
  theme Lace does not know.  Splitter grips and separator lines are
  drawn by LaceStyle, with no Weave paint of their own.
- `QPalette.Accent` is set alongside `Highlight` (LaceStyle's accent on
  Qt ≥ 6.6), so node widgets keep the header colour.
- The theme submenu has "Basics" / "Basics Neo" sections from Lace's
  `THEME_GROUPS`, plus "Other" for plugin or file themes.
- `basic_themes.per_basic_theme(fn)` builds a custom category's per-theme
  overrides for all 16 names (code syntax, plot).

### Stage 0 — preview

- Add `weave/themes/basic_themes.py` with the palette reader, the two
  geometries and `build_basic_theme()`.
- Register **only** `mocha` (Basic geometry) and `mocha_neo` (Neo geometry)
  into `THEMES`, *next to* dark / light / midnight / warm.
- `LaceThemeBridge` applies Lace's native `mocha` / `mocha_neo` for them.
- Smoke test + screenshots of both previews against today's `warm` (the
  theme mocha replaces) and `dark`.

**Stop and review the look.** Knobs most likely to be tuned: header
gradient strength, border widths, port sizes, the header hue palette.

### Stage 1 — all 16 themes

- `BASIC_THEMES` builds all 8 × 2; `THEMES` = `BASIC_THEMES`.
- Delete the hand-written dark / light / midnight / warm overrides
  (midnight's 200-colour trace palette goes too — the base trace palette
  stays in `BASE_DEFAULTS`).
- `warm` → `mocha` alias in `restore_theme()`.

### Stage 2 — dock bridge cleanup

- Remove `derive_lace_spec`, `register_weave_lace_themes`, the `weave_*`
  registry injection and its group; simplify `LaceThemeBridge`.
- Update `tests/test_lace_themes.py` (or equivalent) accordingly.
- Remove the host call sites of `register_weave_lace_themes` (grep `app`,
  Veil).

### Stage 3 — custom categories and menu

- Palette-driven code-syntax and plot overrides for all 16 names.
- Grouped theme submenu.

### Stage 4 — verification and docs

- Tests (see §5), full suite, lint gate.
- Screenshot sheet: 16 themes × one node pair, plus basic vs neo at 100 %
  and 200 % zoom.
- Update the theming section of the docs/README, CHANGE_NOTES entry.
- Commit per stage, push `dev_gui`, sync the Veil rig.

## 5. Tests

New `tests/test_basic_themes.py`:

1. Every Lace basic name has a Weave theme, and vice versa (16 ↔ 16).
2. Palette fidelity: `CANVAS.bg_color == spec.base`,
   `NODE.body_bg == spec.surface`, `NODE.header_bg == spec.accent` for each.
3. Geometry: every `*_neo` theme has the Neo radius/port/trace values,
   every basic one the Basic values; nothing else overrides them.
4. `body_gradient_enabled is False` and `header_gradient_enabled is True`
   for all 16.
5. `header_color_palette` has 12 distinct opaque colours.
6. `apply_theme(name)` succeeds for all 16 and the bridge lands Lace on
   the same name (`dock_style_manager` current theme).
7. Light themes: text is darker than surface; dark themes: the reverse.

Existing tests touching `warm` / `midnight` / `weave_*` are updated in the
stage that removes them.

## 6. Smoke / look checks

`scratchpad/theme_shots.py` (not committed): builds a canvas with two
connected icon-bearing nodes (FileKeywordSearchNode → AdvancedTextLoaderNode),
applies each theme, grabs the viewport at 100 % and 200 %, and composes a
labelled sheet. Also runs `lace_theme_warnings.py` to confirm Lace logs no
warnings when the bridge applies each theme.

## 7. Risks / open questions

- **Header-derived outline.** Nodes currently derive their outline from the
  header colour (`use_header_color_for_outline`). Kept in the preview; the
  alternative is Lace's quieter `border` colour on every node. Check in the
  screenshots.
- **Title text on light headers.** `caramel` / `cream` accents are dark
  amber, fine for light text; `slate`'s deep blue too. Verified per theme in
  Stage 4.
- **Canvas grid contrast** on the mid-tone `slate` / `caramel` / `neutral`
  grounds — may need a per-theme grid mix.
- **Custom node colours** (`_custom_header_bg`) are unaffected by themes.

## 8. Follow-up: the old themes fully gone (2026-10-04)

- **Startup showed the retired dark.** `StyleManager` began with
  `_current_theme = "dark"` over the bare schema defaults, which are the
  old hand-written dark (radius 10, 1.5 px border, …), and `_boot()` marks
  itself initialised before `restore_theme()`. Restoring a persisted
  `dark` then skipped as "already active": the basic `dark` theme was never
  applied. The manager now starts with no theme (`""`), so the restore
  always applies one in full.
- **`warm` → `mocha` alias removed** (no backwards compatibility kept): a
  persisted `warm` falls back to the default like any unknown name.
- **Example widgets** (`widgets/example_custom_widget.py`: `STATUS_BADGE`,
  `SIMPLE_PANEL`) had overrides for the old `light` only; they derive all
  16 from the palettes with `per_basic_theme`, as code-syntax and the plot.
  `test_every_registered_category_covers_every_theme` holds every shipped
  custom category to all 16 names.
- **Plot (`PLOTSTYLE`).** Series colours per theme: 8 hues spread from the
  accent (`hue_palette`, toned basic/neo with `geometry_tone`), walked with
  stride 3 so neighbouring series sit 135° apart, each lifted or darkened
  to 3:1 against the plot ground; the first is the primary line. Lines are
  2 px on basic, 2.5 px on neo. The unused `grid_color` is gone and the
  category's fallback defaults are the basic `dark` palette's, not the old
  dark's.
- **Group inner outline:** `group_outline_radius_extra` (NODE, default 0)
  adds to the concentric corner radius; basic sets 1 px (its 4 px frame
  radius is smaller than the 4.25 px inset, so the corners came out square).

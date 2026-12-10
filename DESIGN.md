# Design system

Goal: a calm, premium, professional look. Deep charcoal-aqua surfaces, one seafoam accent, restrained motion, clear hierarchy. No default framework widgets.

All tokens live in `crates/ui/ui/theme.slint` (`Theme` global). Screens never hard-code colours, radii, spacing or type sizes; changing `Theme` restyles the whole app.

## Tokens

**Surfaces, back to front (dark):**

| Token | Value | Use |
|---|---|---|
| `bg` | `#0b1214` | Window background |
| `panel` | `#0f181b` | Sidebar, inspector |
| `card` | `#142024` | Strips and cards |
| `card-hover` | `#18272c` | Hovered or selected card |
| `raised` | `#1c2e34` | Popups, active tab |
| `track` | `#0c1517` | Slider, fader and meter tracks |
| `border` / `border-strong` | `#1e2f35` / `#2a424a` | Edges |

Light-mode values sit alongside each token.

**Text:** `text` `#e4efed`; `text-2` `#8fa7a3` for secondary text; `text-3` `#5a716d` for labels and hints.

**Accent:** `accent` `#3ddbb5` by default (Settings → Appearance: six swatches, Windows' accent or any colour), plus `accent-soft` (14% alpha, for selected backgrounds) and `on-accent` (text on the accent). Rust (`look.rs`) sets both: the picked colour is lightened (dark theme) or darkened (light theme) just enough to reach 3:1 against the lightest surface it's drawn on (`raised` in dark, `card` in light), and `on-accent` is the dark ink `#04201a` or white, whichever contrasts more.

**Semantic:** `mute` / `danger` `#f2667a`; `solo` / `warn` `#f2c35c`; `ok` `#5bd38e`. In the light theme `danger`, `warn` and `ok` are `#d23f58`, `#a87a0c` and `#23935a`, which read as text on white and still carry dark ink as a fill. `ink` `#04201a` is the text on semantic and bus-coloured fills (chips use it unless they're accent-coloured).

**Meter fill:** a gradient matched to the meter scale (−60 to +3 dB): calm green below −12 dB, amber to −3 dB, red above.

**Shape:** radii `r-xs` 4, `r-sm` 6, `r-md` 10 (cards), `r-lg` 14 (panels), times `rounding` (Settings → Appearance → Corners: 0.25, 0.6, 1, 1.4). Circles and pills keep their own radii.

**Spacing:** `s1`–`s5` = 4, 8, 12, 16, 24 px, times `density` (0.75, 1, 1.25), rounded to whole pixels.

**Type:** every size is times `text-scale` (0.9 to 1.25); `font` is the family (empty: Segoe UI). 10 px labels (uppercase section titles with 0.8 px tracking), 11–12 px body, 14 px strip names, 18 px panel titles, 22 px page titles. Semibold (600–650) for names and values; regular for descriptions.

**Motion:** `fast` 90 ms (hover, toggles), `normal` 160 ms (switches, nav indicator), easing ease-out; both 0 when `animations` is off. Animation is never needed to understand state.

## Components (`widgets.slint`)
- **Chip:** compact toggle for mute (red), solo (amber), routes (the bus colour) and FX enables (accent).
- **Fader:** linear in dB from −60 to +12, with an off stop at the bottom and ticks every 12 dB (0 dB emphasised). Dragging is relative, so the thumb never jumps; double-click resets to 0 dB; the wheel moves 1 dB per step. It shows its local value while dragging so engine echoes can't make it jitter. The thumb's shadow is five faint layers, not a blurred drop shadow: the same look at a fraction of the drawing cost when meters move beside it (PERFORMANCE.md).
- **HSlider / ParamRow:** normalised 0–1. Rust maps it to real units (log for frequency and time) and supplies the readout text. Double-click resets; the wheel nudges.
- **StereoMeter:** RMS as the solid bar, peak as a translucent cap, a peak-hold line (red near 0 dBFS), and a latched clip dot.
- **Dropdown:** a themed popup (std ComboBox follows the platform style).
- **Switch, Card, SectionTitle, Primary/GhostButton.**

## Patterns
- **Strip anatomy, top to bottom:** colour bar → name and source → gain → FX chips → route chips → balance → fader and meter (takes the remaining height) → dB readout → mono/phase → mute/solo.
- **Progressive disclosure:** strips show switches only; clicking a strip opens the inspector with full EQ and dynamics editing.
- **Status:** the top-right pill shows engine state, sample rate and output latency. Devices show a green dot when streaming.
- **Honesty in the UI:** unbuilt features don't appear as dead controls.
- **Effects tab (inspector):** the chain as rows, top to bottom in processing order: switch, name and one-line summary, then small line-icon buttons (move up, move down, duplicate, remove). The selected row has an accent border and opens its editor below: wet/dry first, then the effect's parameters as sliders, switches or menus, generated from its description. "Bypass" turns amber when on.
- **Routing page:** one grid cell or one cable per connection, tinted with the bus colour (cells) or the source colour (cables). Off cells are empty and show "+" on hover; automatic mix-minus sends are faint ("auto"); impossible cells (a bus to itself, a feedback loop) show a dot and a not-allowed cursor, and clicking one explains why. The selected connection gets a white outline or cable and opens one editor bar at the bottom, shared by both views. The keyboard focus is an accent outline. Matrix headers stay in view while the cells scroll. Patchbay boxes show a grab cursor and can be moved; ports show a crosshair and start cables. A cable's level label sits at the first spot along it, nearest its end, that covers no box and no other label; a cable with no free spot has no label.
- **Mixer width:** inputs on the left, outputs on the right. When they don't both fit, the inputs keep 60 % of the width (all they need, if less) and both sides scroll sideways (`Layout.outputs-width`), so neither becomes a sliver. Compact mode the same.
- **Scroll bars beside the content:** Slint's fluent bars (14 px) are drawn over the edge of what scrolls, so scrolling areas keep `Theme.bar` beside their content. Pages, the inspector and vertical mode use `PageScroll` (widgets.slint), whose bar sits in the margin or padding to the right; the mixers' sideways bars sit in the margin under the cards; the matrix and long dropdown lists leave room at their end.
- **Interface modes (`modes.slint`, `layout.slint`):** one mode menu in the top bar. Compact: 82 px strips (name, fader and meter, level, mute and solo), no sidebar or inspector. Vertical: each channel is a row (name and gain on the left; a horizontal fader over a two-bar meter, level, mute and solo; below, effect and route chips and balance, which takes the room left); the inspector sits under the rows and is resized by its top edge. Minimal: a slim header and the chosen faders and mutes, with no meters; the window is exactly as tall as its rows. Performance mode hides meters and turns animations off. Strip width is `Layout.strip-width` (112, 126 or 152 px).
- **Reordering:** drag a strip or bus by its name (past 6 px, so a click still selects it); it fades, and an accent marker shows where it will land. The menu's Move left/right (up/down in vertical mode) stays for precise moves.
- **Cards clip their contents** (strips, buses, compact cards, vertical-mode rows), so the renderer can skip a card that is out of view or untouched by a change. Keep everything inside a card within its edges, shadows included; menus and pop-ups are separate and aren't clipped.

## To review
- Design review (Phase 8, step 5): 2026-12-09, every page in both themes and every mode, and the look settings at their extremes; what it found and fixed is in TESTING.md. Left as is: the patchbay's automatic layout lets some cables pass under boxes, and the light theme's scroll bar is faint until hovered (Slint's style).
- Light theme: first reviewed 2026-12-03 (mixer, routing, inspector, settings); the semantic colours got light-theme shades.
- Fonts: the user picks one of Windows' own (Settings → Appearance); bundling Inter is optional.
- Icons are simple line paths on a 24 px grid (`Icons` global); a fuller set is needed for the later views.

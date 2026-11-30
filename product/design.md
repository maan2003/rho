# design

Sharp `0 px` square corners everywhere (no rounded pills, cards, or shadows), tuned for a fullscreen 13" laptop (`MacBook Air M2`, Asahi Linux + Niri, with a physical top-center camera notch). Screen content fills 100% from `y = 0`; the frame paints only the center `#000` notch mask and the borderless Top-Right Global Status Bar directly on the screen's own surface.

Color values below are the bundled **Rho OKSolar P3** theme; `"theme": "Rho OLED"` in `~/.config/rho-gui/settings.json` picks true black (unknown theme names fall back to Rho OKSolar P3). Sizes are logical pixels and identical across themes. See [design/README.md](design/README.md) for captures and repros.

## Colors (Rho OKSolar P3)

| Token | Value | Meaning |
|---|---|---|
| `reading surface` | `oklch(23.0% 0.018 150)` | Continuous reading/writing field |
| `command strip` | `oklch(25.4% 0.019 150)` | Stuck draft canopy & lifted command strip |
| `prompt surface` | `oklch(27.6% 0.020 150)` | Floating `Prompt` panel (`1 px` `oklch(30.5% 0.016 150)` edge, `oklch(33.5% 0.018 150)` top, no shadow) |
| `current answer` | `oklch(35.5% 0.022 150)` | Highlighted `Prompt` row (`2 px` left `keys in motion` bar) |
| `seam` | `oklch(32.0% 0.018 150)` | `1 px` crisp boundary (`oklch(27.8% 0.016 150)` soft divider) |
| `behind the prompt` | `rgba(0,0,0,0.35)` | Uniform dim over screen, top-left heading, AND Top-Right Status Bar while a `Prompt` is open |
| `notch mask` | `#000000` | Square mask (`~210 px × 32 px`) framing physical notch |
| `reading text` | `oklch(70.9% 0.012 95)` | Agent prose & body text (one calm voice, read or unread) |
| `title` | `oklch(78.0% 0.012 95)` | Page headings (weight `400`, color alone sets them apart) |
| `quiet` | `oklch(56.0% 0.012 110)` | Settled context, `:labels`, `away`/`stuck` notices, `NOR`, `Flash`, overflow |
| `attention` | `oklch(79.5% 0.145 78)` | `↑ new`, `MOCK` mode badge, column-strip chevron, unknown `:tokens` while typing, card wait words in `Places`. Never a turn age; no `●` lamp |
| `lost connection` | `oklch(63.1% 0.160 21.6)` | `needs you` host state or an `away` host needed by the open screen |
| `failed` | `oklch(75.0% 0.145 25)` | Failed stop / refusal echo |
| `answer` | `oklch(78.0% 0.105 230)` | Explanatory echoes (`oklch(74.0% 0.130 145)` for positive confirmations) |
| `link` | text's own color + `1 px` `quiet` underline `3 px` below | Reads naturally in prose without pulling the eye (2026-11-29) |
| `marked` | `oklch(72.0% 0.072 185)` text + `oklch(60.0% 0.085 185)` `2 px` left gutter | User's `Draft` & sent messages, known `:tokens`, prompt query matches |
| `keys in motion` | `oklch(82.0% 0.125 185)` | Font color only (never a pill) for `INS` mode, `f` hint labels, active choice bar |
| `search match` | `oklch(35.0% 0.085 85)` fill under text's own color | High-contrast (`≥ 4:1`) `/` and `?` matches & selections |
| `choice value` | `oklch(66.0% 0.120 135)` | Live argument/value preview on `Commands` rows |
| `point` | `oklch(78.0% 0.012 95)` | Editor caret (never blinks, 2026-11-29) |

## Type & prose breaking

- **Font:** Rho Font, `15.5 px` editor/reading (`14.5 px` UI), weight `400` (`650–700` for emphasis like `INS` or bold prose; headings stay `400`). Overridable via `RHO_GUI_FONT_FAMILY` / `RHO_GUI_FONT_WEIGHT`, not per-device size scale.
- **Line height (`reading rhythm`):** `1.55×` (`24 px`).
- **Prose breaking:** Knuth–Plass ragged-right paragraph breaking; never 1 short orphan word alone on the last line; rare English hyphenation on 6+ letter words (never 2 lines running, never the penultimate line, ≥2 before / ≥3 after; never hyphenating code, links, or identifiers).

## Geometry & layout

- **Corner radius:** `0 px` everywhere.
- **Top band:** `32–34 px` high (`14 px` `top gap` below it; `12 px` gap between items in top ears and before the notch mask). Raw `Guest` surfaces start below the `34 px` top band under their own top-left title row.
- **Left `sheet edge` (`36 px` from window left = `24 px` inset + `12 px` gutter):** `Thread` and `:log` sheets — and their top-left headings — anchor at `36 px` at any window width (not centered, 2026-11-29), giving wide windows to text and multi-column strips.
- **Measures:** `128 ch` sheet width from `sheet edge`; `80 ch` soft-wrap (`prose measure`) for prose, quotes, code blocks, and tables (never hard-wrapped; wraps at window width if narrower); `2 px` teal gutter bar + `10 px` air on Draft and user messages.
- **Desk:** `92 ch` centered view-only tabular list (title row aligned to table's left edge).
- **Prompt panel:** `104 ch` floating square panel at `y = 92 px`, up to `8` visible answer rows, over `behind the prompt` dim (only the prompt panel and notch mask stay bright).
- **Unified Tonal Canopy (stuck Draft):** when `Draft` scrolls past top, the entire top zone from `y = 0` to one `24 px` row (`canopy band`) below Draft's last line lifts to `command strip` across full width — zero seam/shadow, `0 px` text shift, `↑ new` right-aligned in `attention` when unseen messages arrive.
- **Sending feedback:** sent user messages appear immediately in final layout; only if delivery takes `> 2 s` (`slow send`) do they turn `quiet` until accepted (no `sending…` flicker tag).
- **Quotes:** keep `>` marker inline on `reading surface`; multi-line quote blocks start folded to first line + `…`.

## Timing

- `echo life`: `4 s` (cleared early by next prompt/key)
- `slow send`: `2 s`
- `age beat`: `1 min` on rows; card ages step `now` (<1m) → minutes (<1h) → tenths of hour (<1d) → tenths of day
- Transitions: immediate cut (no decorative animation).

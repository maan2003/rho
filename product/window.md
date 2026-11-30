# window

One full-bleed window showing one screen at a time. Screen content owns 100% of the canvas from `y = 0`, reserving space for only two global top overlays: the square `#000` center notch mask (`toggle notch mask`) and the borderless **Top-Right Global Status Bar** sitting directly on the screen's own surface.

## Global keys & navigation

Navigation is **pure MRU** — no linear back/forward stack. Every screen remembers its scroll position.

| Key | Action |
|---|---|
| `space f` | Open **Places** (empty + `enter` flips to previous place) |
| `:` *(or `ctrl-shift-;` in `INS`/`Guest`)* | Open **Commands** |
| `space-j` *(or `ctrl-j`)* | Deal next waiting card (see [deal.md](deal.md)) |
| `space-shift-j` *(or `ctrl-shift-j`)* | Close screen and deal next card |
| `tab` | Toggle **Desk** (`tab` on Desk returns to previous place) |
| `q` *(or `ctrl-shift-backspace` in `INS`)* | Close screen → previous place (on attached `Terminal`/`Desktop`/`:log`, returns to thread column) |
| `ctrl-alt-m` | Open a fresh unsent thread |
| `space` *(in `NOR`)* | Silent prefix (no popup menu): `f` Places, `u` undo, `m` mute, `s` snooze, `d` done |

### OS keyboard layer (`keyd`)
`keyd` maps logical hold-chords to function keys so they work reliably everywhere (including `INS` and `Guest`, rollover solved at OS layer):
- `space-j` → `f20` · `space-shift-j` → `f16` · `physical-escape` (literal `escape` to guest) → `f9`
- Tap `space` → `space` (`NOR` prefix) · Tap `capslock` → `escape` (rho `NOR`).

### Verdict chord scope (`space d/m/s`)
- **`space m` (mute)** and **`space s` (snooze/reminder)** work on **any** open `Thread` (remote or `🔒` local, waiting or not, plus its attached `Terminal`/`Desktop`/`:log` in `NOR`).
- **`space d` (done)** works on a waiting or skipped thread (otherwise echoes `not waiting here`).
- **`usage.Chart`** takes `space s` (`until reset`) while an allowance `needs you` card is active; otherwise non-card screens (`Desk`, `Page`, `Usage`) take only `space f` and `space u`.

### Dual-escape rule for `Guest` surfaces
In `Page`, `Terminal`, `Desktop`, or a focused `Mock` input, live keys go straight to the guest (no stolen `space` or window chords). Pressing `escape` always drops to rho `NOR`; `physical-escape` forwards literal `escape` to the guest; `alt-h`/`alt-l` slides between a thread and its attached `Terminal`/`Desktop` from any mode; `ctrl-shift-;` opens Commands; `ctrl-alt-m` starts a thread; `space-j` / `space-shift-j` deal directly. If a guest dies (mock stopped, message edited, flash expired, terminal disconnected), keys stay inert until `escape`.

## Top-Right Global Status Bar & Echo

Lies directly on the screen's own surface (or a stuck draft canopy) from the right edge of the notch to the window edge — dimmed along with the screen whenever a `Prompt` opens.

Shows, right-to-left:
1. **Mode:** `NOR` (quiet), `INS` (teal font color only, never a pill), or `MOCK` (attention color while typing inside a `Mock` input). No `●` waiting lamp.
2. **Exception-only notices:** `<host> away` or `<host> · <provider> stuck · N` in quiet; `<host> needs you` (key touch/enrollment) or an `away` host required by the open screen in red; unpaired reminder in quiet.
3. **Active dealer focus:** `focus :rho` or `quiet 32m` when active.
4. **Echo line:** One-line confirmation or refusal (`4 s` life), temporarily hiding quiet notices so it has room without shifting screen layout. Recent echoes stay readable via `show messages`.

Each screen paints its own top-left title row on the left `sheet edge` (clipped with `…` before the notch). When a `Terminal` is in view, the whole window switches to the terminal's monospace face.

## Places (`space f`)

Upper-third `104 ch` floating square panel (`y = 92 px`, dimmed backdrop).
- **Blank query:** pure MRU recent places (excluding current, including unsent threads), then waiting cards. `enter` flips to the previous place.
- **Typing:** matches words in any order across place names, `:labels`, and full text of all messages + every unsent draft on this device (current draft first). Waiting threads rank ahead of settled equal matches; current place ranks last.
- **What appears in Places:** `Thread`s (remote and `🔒` local), `browser.Page`, `browser.Bookmark`, and `usage.Chart`. Never commands, `:worksets`, `:log`, or thread-attached `Terminal`/`Desktop`.
- **Filters:** `/` (message text only), `local:` / `note:`, `working:`, `stopped:`, `stuck:`, `unsent:`, `muted:`, `skipped:`, `snoozed:`, `ship-it:`, or choosing a `:label`.
- **Row display:** subject (`🔒` if local), card words when waiting (`unsent`, `stuck`, `<host> away`, or latest words/newest flash otherwise), matched line snippet for text hits, quiet `:labels`, and flush-right shortcut if any (`tab` on `desk`). Full-text opens jump straight to the matched line.

## Commands (`:`)

Same upper-third `104 ch` floating panel — the **complete directory of every action in rho**, globally reachable from any screen (never hidden by screen context).
- **Blank query:** recently run commands first, then every command with flat verb-noun names (no breadcrumb prefixes), live context target/value (or `pick …` when ambiguous), and flush-right shortcut keys.
- **Weighted aliases:** `ship-it` → `allow main pushes`, `log` → `open log`, `kill` → `stop agent` / `cancel agent request`, `model` → `set agent runtime`, `new note` → `new local thread`, `snooze` → `snooze thread`, `wake` → `unsnooze thread`, `focus`/`quiet`/`dnd` → `set dealer focus`.
- **Inline args & overrides:** type a value or target right after the command to run in one shot (`:ship-it 2d`, `:model sol-medium`, `:stop agent clock`, `:focus rho`, `:quiet 45m`, `:rename New title`, `:snooze 3h`, `:open https://…`).
- **Performance report:** `upload performance report` sends the last 30s of draw/timing data (never screen text) to the first attached host.

## Prompt

Single-line input with completion used by `Places`, `Commands`, and follow-up questions. While open, the screen underneath freezes and dims.
- `enter` / click accepts · `ctrl-n` / `ctrl-p` / arrows move · `tab` completes · `ctrl-w` deletes word · `ctrl-a` start of line · `ctrl-u` clears · `escape` / `ctrl-g` cancels.
- Secret prompts (e.g. pairing phrase) display typed text normally but keep nothing in prompt history.

## Decided & rejected

- **Decided (2026-11-30):** Asymmetric 4-surface grammar (`Write`, item-level `Read`, `Guest` with `MOCK` badge, `Prompt`); pure MRU navigation; global flat-name `Commands`; silent `space` prefix; `space m`/`space s` on any open thread; `/`/`?` on every `Write`/`Read` surface echoing `search wrapped`.
- **Rejected:** Linear back/forward history stack (`ctrl-k`/`f21`); `which-key` / `window.Menu` popup on `space`; mixing places and commands in one prompt; listing `:worksets` or thread-attached tools in `Places`; breadcrumb command prefixes (`agent ›`); per-place exit chords (`ctrl-shift-f9/f10/f11`); flat character cursor walking read-only HTML screens; separate `DRAFT` mode or double-`escape`.

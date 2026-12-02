# design

The built window puts the work in one editor with sharp `0 px` square corners throughout (no rounded pills or cards), tuned primarily for a fullscreen 13" laptop display (`MacBook Air M2`, Asahi Linux + Niri, with a physical top-center camera notch). There is no frame-owned left header bar: each screen's own content fills 100% of the window from `y = 0` and reserves space for only two global top overlays — a **square black center notch mask** and the borderless **Top-Right Global Status Bar**, which has no field of its own and lies on the screen's own surface, so the top row reads as one seamless band split only by the notch. Colour values are for the bundled theme, Rho OKSolar P3; `"theme": "Rho OLED"` in `~/.config/rho-gui/settings.json` picks the true-black theme for an OLED display instead, and a theme name rho does not know draws in Rho OKSolar P3. Sizes are in logical pixels and the same in every theme. The [renders](design/README.md) show the states and how to reproduce them.

## token color
- reading surface · `oklch(23.0% 0.018 150)` · the continuous field the user reads and writes on.
- notch mask · `#000000` · solid square black rectangle framing the physical top-center notch so it reads as crisp square geometry.
- reading text · `oklch(70.9% 0.012 95)` · every agent turn and body text, read or unread, in one calm OKSolar voice (no brightness split between unread and read).
- title · `oklch(78.0% 0.012 95)` at the text's own weight · a page heading's title, one step brighter than the text.
- quiet · `oklch(56.0% 0.012 110)` · context that can wait: settled things, Desk's `away` tag, host tags, calm `away` host notes in the Top-Right Global Status Bar, `NOR` mode, and hints.
- attention · `oklch(79.5% 0.145 78)` · something to act on: `↑ new` in a stuck draft canopy, `MOCK` mode badge, or unrecognized `:tokens` while typing. Never a turn age; no `●` waiting lamp.
- lost connection · `oklch(63.1% 0.160 21.6)` · a host the user cannot reach (`needs you`, or an `away` host required by the open screen).
- failed · `oklch(75.0% 0.145 25)` · a step that did not finish successfully.
- answer · `oklch(78.0% 0.105 230)` · short explanatory notices (`oklch(74.0% 0.130 145)` for positive echoes).
- link · the words' own colour with a `1 px` `quiet` underline `3 px` below them · a link in a message reads as part of its sentence and does not pull the eye from the words around it (2026-11-29: the user found `answer`-coloured links too loud).
- marked · `oklch(72.0% 0.072 185)` text with `oklch(60.0% 0.085 185)` `2 px` left gutter bar · muted teal marking the user's own Draft and messages in a thread, plus prompt query matches and choice keys.
- search match · opaque `oklch(35.0% 0.085 85)` background highlight under the text's own color (at least `4:1` for both `reading text` and `marked`), also the selection, since a `/` match is selected · makes `/` and `?` matches stand out clearly inside both agent prose and muted-teal user messages.
- keys in motion · `oklch(82.0% 0.125 185)` · font color only (never a background pill) for `INS` mode and active keyboard hints.
- choice value · `oklch(66.0% 0.120 135)` · the value attached to a choice, not its name or key.
- point · `oklch(78.0% 0.012 95)` · where the user's attention is in the editor, and marks that guide the eye through text.
- current answer · `oklch(33.0% 0.022 150)` · the prompt row that Enter would take; its quieter words draw in `reading text` on it, at least `4.5:1`.
- seam · `oklch(32.0% 0.018 150)` · a crisp `1 px` square boundary (`oklch(27.8% 0.016 150)` for soft internal dividers).
- code surface · `oklch(25.8% 0.019 150)` · the field under a fenced code block, a step off the `reading surface`.
- command strip · reading surface lifted slightly (`oklch(25.4% 0.019 150)`) · the area that takes a question or choice, and `chat.Thread`'s canopy while its draft is stuck.
- focus wash · reading surface lifted a whisper (`oklch(25.1% 0.019 150)`), and a whisper of teal (`oklch(25.3% 0.026 172)`) under the user's own · the field under the message a thread's focus rests on.
- draft rail empty · `marked` bar at `38%` (`oklch(60.0% 0.085 185 / 0.38)`) · an empty Draft's rail while the keys are elsewhere, so the Draft never vanishes.
- column pip idle · `attention` at `42%` (`oklch(79.5% 0.145 78 / 0.42)`) · the pips of the columns that show under a strip of a message the focus is not on.
- behind the prompt · black at `35%` opacity · the laptop screen and the status right of the notch are still there while the prompt panel takes the keys.

## token type
- editor text · Rho Font, `15.5 px` (`31` device px at the laptop's 2x; UI text `14.5 px`), weight `400` · one crisp grid from the work to the prompt and top ears. A device may name another family and weight (`RHO_GUI_FONT_FAMILY`, `RHO_GUI_FONT_WEIGHT`), not another size (2026-11-28: sizes are rho's defaults, not a per-device scale).
- reading rhythm · `1.55` times the editor text size, `24 px` (`48` device px) (`Balanced`) · comfortable breathing room for reading long threads.
- emphasis · weight `650–700` · make an unread name, a known `:token` in the Draft, `INS` mode, or menu title findable without making it larger. Page heading titles stay at weight `400`: `title` color alone sets them apart.
- code text · the terminal's monospace face (Lilex) at the `editor text` size, ligatures off so `->` and `::` show as typed · fenced code blocks in a message; inline code keeps the prose face.
- truncation · a line short of room ends in `…` right after its last letter, never after a space (`acceptance…`, not `acceptance …`).
- prose breaking · ragged right, lines chosen together for the whole paragraph as TeX does (Knuth–Plass), never one short word alone on the last line, and English words of 6+ letters hyphenated rarely (never two lines running, never the line before the last; at least 2 letters before the hyphen and 3 after) · an even right edge without justifying. Code, links, and identifiers (words with `_`, `/`, `.`, digits, or inner capitals) are never hyphenated; code blocks wrap as they always did.

## token space
- corner radius · `0 px` · sharp square corners on every bar, border, notch mask, code block, table, and callout; the one exception is the `focus wash`, at `3 px`, and a column pip's round ends (2026-12-02).
- top line · `32–34 px` · global top overlays only: center square black notch mask (`~210 px`, toggleable via `toggle notch mask`) and the borderless Top-Right Global Status Bar (right of notch to window edge, on the screen's own surface). Screen content owns `100%` of the window from `y = 0`, reserving space for those overlays (raw guest surfaces start below the `34 px` top row, under a title row at top-left like any screen's).
- top gap · `14 px` · air between the `top line` and row 1 of a screen's sheet (`sheet::page` screens and `desk.Desk`).
- heading edge · a screen's top-left heading starts on its sheet's left edge (`sheet edge`, where the sheet's words start), and is cut a `same band gap` before the notch mask.
- sheet edge · `36 px` from the window's left edge: the `reading inset`, then a `12 px` gutter that the user's bars hang in · the reading screens' sheets (`chat.Thread`, `agents.Log`) and their headings start there at any width, keeping Draft, text, gutter bars, and images on one straight left vertical edge near the window's left, so a wide window gives its width to the words and to long messages' columns rather than to a centered margin (2026-11-29: the user found the centered margin too wide).
- sheet measure · `128 ch` from the `sheet edge` · the widest a sheet's own lines and inserts run; long messages' columns run past it (`chat.a long message reads as a strip of columns`).
- prose measure · `80 ch` (a width: 80 times the advance of `0`, about 90 letters of Rho Font prose) · the editor soft-wraps every line of a thread at it, prose, quotes, code blocks, diffs, and tables alike, and the Draft too; message text is never hard-wrapped. A window narrower than the measure wraps at its own width.
- same band gap · `12 px` · separate items inside each top ear.
- reading inset · `24–28 px` · calm side breathing room from the window edge.
- seam width · `1 px` · soft internal dividers and the prompt panel's faint edge.
- command strip breath · `2 px` above and below · keep prompt and menu close to the text rhythm.
- canopy band · one `reading rhythm` row below a stuck draft's last line · holds `↑ new`, its right end on the mode word's right edge, and ends the canopy on a row boundary, so the canopy's lower edge never cuts through a line of the history below it.
- draft gutter stroke · `2 px` teal left gutter bar beside every line of the thread draft and user messages, with `10 px` of air before the first letter (a `12 px` sheet gutter) · keeps the left edge fixed while distinguishing user voice from agent voice.
- focus wash · the `focus wash` colour under the focused message, `5 px` above and below its words and `12 px` past their right edge (past the last column that shows, in a strip or two columns), `3 px` corners, with the message's own `2 px` gutter bar in `title` (in `keys in motion` on the user's) · marks the focused message with one bar and moves nothing: every message has the same box, focused or not, so `j` and `k` only repaint.
- column pips · a `14 × 3 px` dash with round ends for each column of a strip, `5 px` apart, right-aligned to the strip's right edge `9 px` below it; the columns that show in `title` on the focused message (`column pip idle` otherwise), the rest in `seam` · says how many columns a strip has and which show, only while it scrolls sideways.
- agent message gap · one `reading rhythm` row and `12 px` (`36 px`) between two agent messages one under the other; a turn between the user and an agent, or to and from rho's own lines, stays one row (`24 px`) · keeps two agent messages from reading as one.
- row air · two text spaces · leave space between a row name and its words.
- caret air · `2 px` clear between a bar caret (the prompt line, the Draft in `INS`) and the letter before it.
- prompt panel · `104 ch` floating square panel with its top at `y = 104 px` (`70 px` below the `top line`, clear of the descenders on a stuck draft's second row), on a lifted `oklch(27.6% 0.020 150)` surface with a faint `1 px` `oklch(30.5% 0.016 150)` edge, a step lighter `oklch(33.5% 0.018 150)` on top, and no shadow, over the screen dimmed by `behind the prompt` · brings `Places`, `Commands`, and `:snooze` into natural eye line without jumping to the bottom edge.
- prompt answers · up to eight visible rows · keep the answer being considered in sight without making a second screen.

## token time
- echo life · `4 s`, whatever the user presses meanwhile and even when the screen that said it has closed · long enough to see the result of the last action in the Top-Right Global Status Bar (temporarily hiding quiet notices; full history in `show messages`).
- slow send · `2 s` · how long the user's sent words read as sent before they turn `quiet`; a host that takes them in time never shows a sending state.
- age beat · `1 min` · refresh elapsed ages on thread summaries without a ticking clock on every row.
- card age step · `now` during the first minute, nearest minute thereafter under an hour, tenth of an hour under a day, tenth of a day after that · change the words when the displayed age changes.
- while needed · event-bound, no fixed duration · the signal or open choice stays while it is true or still takes the next action.
- cut · immediate, no transition · hand the keys or the line to the newly active thing.

## part Status line
decided: 2026-11-28 · no frame-owned left ear; active screen content fills 100% from y=0 and reserves space for only two global top overlays — center square `#000` notch mask (~210px × 32px) and the borderless Top-Right Global Status Bar (echo, active focus, host exceptions, quiet NOR / font-color-only teal INS with no pill — NO `●` waiting lamp) on the screen's own surface, dimmed with the screen when a prompt opens
purpose: keep global rho status (echo, active focus, degraded hosts, mode) in the free top-right space next to the laptop's physical notch without adding a full-width chrome bar or stealing vertical pixels from the screen's own content.
looks: the active screen fills 100% of the window from `y = 0` and owns the top-left zone beside the notch for its own content, starting on its sheet's left edge (`heading edge`): page title in `title` at weight `400`, quiet `:labels` / `🔒` / page markers (`desk · N wait · M skipped`, `ship-it · 28m`, `muted`, `snoozed · 2h`, `stuck`) — omitting model name and redundant `waits · 4m` on `chat.Thread`; `agents.Log` puts its runtime there. Over the top edge (`32–34 px`, `0 px` radius), the frame paints only:
- **Center (notch mask):** a solid `notch mask` (`#000000`) square rectangle (`~210 px`) framing the physical top-center camera notch with crisp `0 px` square corners. Can be toggled off manually via `toggle notch mask` in `window.Commands` (when off, the black rectangle disappears cleanly).
- **Top-Right Global Status Bar:** fills from the right edge of the notch mask to the right window edge with no field, border, or seam of its own: its words lie on whatever the screen paints there (`reading surface`, or `chat.Thread`'s canopy while its draft is stuck), so the top row reads as one seamless band split only by the notch. It holds the `Echo line` (which temporarily hides quiet notices during its `echo life` so it has full room), active dealer focus (`focus :rho` / `quiet 32m` in `quiet`), exception-only host/runtime notices (`<host> away` or `<host> · <provider> stuck · N` in `quiet`, `<host> needs you` in `lost connection`), and the mode word (`NOR` in `quiet`, `INS` in bold `keys in motion` font color only — never a background pill, `MOCK` in `attention` while typing in a `chat.Mock` input). No `●` waiting lamp.
states:
- ordinary: screen content owns the full canvas (including top-left title row beside the notch; raw guest surfaces like Terminal/Browser/Desktop start below the `32 px` top row with a quiet rho title row at top-left); the Top-Right Global Status Bar shows active dealer focus (when set) and `NOR` (`INS` while typing or in live raw places).
- host state: silent when all hosts are online; a host going away is not echoed, and an `away` host shows calmly in `quiet` in the Top-Right Global Status Bar (turning `lost connection` red only when a host is in `needs you` state or when an `away` host is required by the screen currently in view).
- unpaired: a `quiet` notice in the Top-Right Global Status Bar that verdicts stay on this device; after a pending `new` phrase is made, `secret phrase made · write it down with show secret phrase` in `attention` until the user has seen it, or `your other devices hold a phrase · pair device` in `attention` when the first host held one already (`hosts.Pair this device`).
- echo: the `Echo line` appears in the Top-Right Global Status Bar, temporarily hiding quiet notices (`gpu-box away`, unpaired note) during its `echo life` without disturbing the screen's content or mode word; recent echoes remain readable via `show messages` in `window.Commands`.
- prompt open: the `behind the prompt` dim covers the entire screen content layer and the Top-Right Global Status Bar alike (the screen's top-left title row and the status right of the notch dim together), leaving only the `104 ch` prompt panel and the center notch mask (if enabled) bright.
used on: `window.Screen`, including `desk.Desk`, `chat.Thread`, `agents.Log`, `browser.Page`, and `usage.Chart`.
captures: [dealt clock thread](design/laptop-card.png).

## part Echo line
decided: 2026-11-26 · lives in the borderless Top-Right Global Status Bar, temporarily hiding quiet notices so it has full room; full history via `show messages`; leaves screen content untouched
purpose: answer the action the user just took without opening anything or shifting screen content.
looks: one line in `editor text` in the Top-Right Global Status Bar (`answer` / positive green for confirmations, `failed` for refusals), temporarily hiding quiet notices (`gpu-box away`) so it fits cleanly before the mode. An echo says what happened first and names the thread or page after it (`done: Flaky clock test`, `skipped (20m): Flaky clock test`), so a long one gives up the name, never the consequence: it stays right of the notch mask and is cut at its end with `…` before it reaches the mask, never painted over it; `show messages` keeps it whole.
states:
- quiet: absent; the Top-Right Global Status Bar stays calm with focus, exception notices, and mode.
- answer or refusal: the first line of the latest notice appears in the Top-Right Global Status Bar for its whole `echo life`, whatever the user presses meanwhile, until a newer answer replaces it; a prompt dims it with the rest of the screen. Recent echoes stay available via `show messages`.
used on: `window.Screen`, including `chat.Thread` and `desk.Desk`.
captures: [done echo back on Desk](design/laptop-echo.png).

## part Row
decided: 2026-11-30 · keep the built simple view-only `92 ch` text list on `desk.Desk` (no cursor, no selection, no graphic widgets; `desk · N wait · M skipped` in top-left; up to 7 rows: subject · optional `failed`/`away` tag · quiet `:label` · quiet right age + `and N more`); `Places` and `Commands` live inside the upper-third `104 ch` square prompt panel with keys shown quietly flush-right
purpose: let the user glance at waiting work on Desk or pick a place, command, or snooze time cleanly in tabular alignment.
looks: one row of `editor text` (`0 px` corners).
- on `desk.Desk`: pure view-only `92 ch` tabular text list starting on row 1 after the `top gap` (`desk · N wait` and quiet `· M skipped` sit in Desk's top-left title row on the table's left edge; `away` hosts stay in the Top-Right Global Status Bar). Up to seven 1-line rows in deal order: subject (`🔒` if local), quiet `from · …` context after the subject when the card has one, optional exception tag (`failed` / `lost` / `needs you` in `failed`, `away` or `draft` in `quiet`), right-aligned `quiet` primary `:label`, and right-aligned `quiet` age; `and N more · …` sits quietly below. No cursor and no row selection.
- on `window.Places`: inside the upper-third `104 ch` square prompt panel; columns show clean subject/name (`🔒` if local), the `away` tag in `quiet` right after the subject of a thread whose host is away (as on `desk.Desk`), `attention` card words or `quiet` latest words (or matched text snippet for full-text search), `quiet` `:labels`/kind, and flush-right key sequence if the place has a shortcut. Query matches use `marked`; the highlighted prompt row uses `current answer` fill with a `2 px` left `keys in motion` bar.
- on `window.Commands`: inside the upper-third `104 ch` square prompt panel; lists **every** action in rho (including `deal next`, `close and deal`, `done`, `mute`, `unmute`, `snooze thread`, `unsnooze thread`, `undo`, `open log`, `allow main pushes`, `revoke main pushes`, `new thread`, `new local thread`, `open places`, `open desk`, `close screen`, `show messages`, `toggle notch mask`). Each row shows flat verb-noun command name in `reading text`, visually distinct parsed inline target/argument (or live resolved snooze timestamp preview), live target/current value in `quiet` / `choice value`, and its key sequence quietly flush-right; a row short of room cuts its word first, then the typed value, never the command name. Query matches use `marked`; the typed value draws in the terminal's green, its bright green on the chosen row, where the quiet words draw in `reading text`.
states:
- desk: up to seven 1-line rows in deal order + quiet overflow (`and N more`); counts from local cache while hosts connect.
- places (`window.Places`): MRU rows or search/full-text matches with highlighted matches.
- commands (`window.Commands`): all rho commands (recents first when blank) with inline arguments, live target/preview, and flush-right shortcut keys.
- empty: Desk reads `desk · 0 wait` in its top-left title row once all attached hosts answer; `Places` and `Commands` show `no match` when no row fits the query.
used on: `desk.Desk`, `window.Places`, and `window.Commands`.
captures: [laptop Desk columns](design/laptop-desk.png) and [matched palette row](design/laptop-prompt.png).

## part Message header
purpose: identify who wrote the message and when, before the user reads its words.
looks: the name in `marked` with `emphasis`, then a centered dot and `quiet` time, on a line above the message in `editor text`.
states:
- delivered: `you` or the agent/actor name, and the time. An edit adds no mark.
- sending: the header reads `you · sending…` in `quiet` until the host has the message.
used on: `agents.Log` (expanded payloads). In `chat.Thread` the voice is told by colour, see `Message`.
form: `you · 2m` or `clock@lab · 1m` above the words; see `Message` for the separate thread form.

## part Message
decided: 2026-11-27 · agent is primary unmarked reading voice in one calm `reading text` (no unread/read split); user is muted teal with 2px left gutter bar and 10px of air; no ages on messages or flashes (2026-11-28: the user does not use them); 128ch sheet, everything soft-wrapped at 80ch (code, diffs and tables too, 2026-11-28); the sheet from a 36 px left edge, not centered (2026-11-29); no date separators, no history folding; fenced code in monospace on `code surface`, back-to-back agent messages `36 px` apart (2026-12-01); the focus a `focus wash` under the message with its one gutter bar brightened, never a second bar beside it (2026-12-02, was a focus bar in its own slot)
purpose: let the user read an exchange and know who said what immediately, with nothing between messages but clean space.
looks: laid out inside the `sheet measure` (`128 ch` from the `sheet edge`). Every line, prose, quotes, code blocks, diffs, and markdown tables, soft-wraps at `prose measure` (`80 ch`) on the same straight left edge (`0 px` corners); a list's numbers and bullets start on the `sheet edge`, and a wrapped list item or quote hangs under the words after its marker. The project/agent's message is the primary unmarked reading voice, in `reading text` whether read or not, with no bar; the user's own message uses muted teal (`marked`) with a `2 px` teal bar in the left gutter beside every line and `10 px` of air before the words. Messages are set apart by space alone: a turn between the user and an agent keeps the tight rhythm, since the voice bar already tells them apart, and back-to-back agent messages sit `agent message gap` apart so two of them never read as one. A fenced code block is set in `code text` on `code surface`, its edge on the `sheet edge` and its code inset `8 px` (`4 px` above and below, `0 px` corners), so code never reads as prose; it still wraps at the `prose measure`. Inline code stays in the prose face. A message carries no age; the card and `window.Places` say how long a thread waited. No date separator rows and no collapsed history folds. A `quiet` name line appears above a message from a third voice (or agent short code when multiple agents speak live); `· taken back` sits in `quiet` at the end of the prose.
states:
- focused: the message the thread's focus rests on lies on the `focus wash`: an agent's with its gutter bar in `title`, the user's own (or a `🔒` entry) on the teal wash with its bar in `keys in motion`; nothing moves as the focus steps. While the `Draft` is in `INS` no message shows the wash, the user's keeps its plain teal bar, and the caret is the only mark.
- flash: a `chat.Flash` in `quiet`, with no age; an agent's earlier fresh flashes fold to one `quiet` line, `+2 earlier`.
- sending: the user's words read as sent, in place and laid out as they will stay, so nothing moves when the host takes them. After `slow send` they turn `quiet` until the host has them. No `sending…` tag (2026-11-28: the tag came and went on every send and looked like a flicker).
used on: `chat.Thread`.
form: [project and user message on the laptop](design/laptop-card.png) and [the open thread](design/laptop-reading.png).

## part Quote
purpose: let the user read the words another message is answering without mistaking them for new words.
looks: quoted Markdown keeps its `>` marker in the reading line. The words use `editor text` on the `reading surface`, without a separate quote panel.
states:
- plain: the body has no quote marker.
- quoted: `>` starts the quoted line; a block of several lines starts folded to its first line and `…`. The reply can follow in ordinary text.
used on: `chat.Thread` when the writer includes quoted Markdown.
form:
```text
> Fix the clock test that fails one run in five.
A separate clock per test should do it.
```

## part Draft
decided: 2026-11-30 · full Helix `Write` surface on row 1 of every `Thread` (including fresh unsent threads — never stuck on `Desk`), 2px teal left gutter bar, zero `reply` placeholder text, 80ch wrap inside 128ch sheet, no divider line below it, live highlight on known vs unknown `:tokens`; stuck, lifts whole top zone into one borderless canopy; an empty Draft keeps a faint rail and a quiet `Reply…` / `Write…` (2026-12-02, was no placeholder and no bar)
purpose: let the user write the next message (or start a fresh unsent thread) without leaving the buffer.
looks: the user's words in muted teal (`marked`), matching their sent messages, on row 1 at the top of the `128 ch` sheet (wrapping at the same `80 ch` as the messages), separated from the newest message below by space alone (a blank line, no divider line), with a `2 px` teal bar (`draft gutter stroke`) in the left gutter beside every line. Known `:tokens` highlight in `marked` at `emphasis` weight while typing; unknown `:tokens` highlight distinctly in `attention`.
states:
- empty: a faint rail (`draft rail empty`) with the keys elsewhere, in `title` with the block point in `NOR`, and in `keys in motion` with the thin caret in `INS`; and a placeholder in `quiet` at `72%`, `Reply…` in a host's thread and `Write…` in an unsent or `🔒` one, `16 px` past the `sheet edge` (clear of `NOR`'s block point, an em wide) or `6 px` past it in `INS` (`caret air` past the caret). It takes no keys or clicks, and goes with the first character, a line break included.
- stuck in a thread (the Unified Tonal Canopy): the whole top zone, from `y = 0` down to one `canopy band` below the draft's last line, becomes one borderless canopy in `command strip` across the full window width. It takes in the thread's heading, the `top gap`, the draft, and the Top-Right Global Status Bar on the other side of the notch. Its tone alone sets it apart from the history below: no seam, no hairline, and no shadow. The draft's text and gutter bar keep the exact `x` and `y` they had inline (`0 px` shift), and no pixel of the history shows above the canopy's lower edge. The only words added are `↑ new`, in `attention` in the band, its right end on the mode word's (`NOR`) right edge, when unseen messages arrive while scrolled; it moves neither the draft nor the history.
- writing: the cursor sits in the draft and the Top-Right Global Status Bar's mode word says `INS` in teal font color (no pill); on return to `NOR`, the cursor remains in the draft.
- after send: `enter` sends exactly what the draft shows, however soon after the last key. In an existing thread, the words become the newest message right below the draft, marked while on their way, with the draft empty and nothing scrolling. In a fresh unsent thread, the work starts and the echo names the started thread (and any auto-registered `:label`) in the Top-Right Global Status Bar.
used on: `chat.Thread` (both remote work threads and `🔒` local private threads).
form: [empty reply](design/laptop-card.png) and a [stuck reply with new message](design/laptop-reading-notice.png).

## part Prompt
decided: 2026-11-28 · floating 104ch square panel with its top at y = 104px (2026-12-02, was 92px: it touched a stuck draft's second row), lifted above the screen by its 27.6% surface and a faint 1px edge (30.5%, 33.5% on top) with no shadow, over a 35% black dim of the screen, its heading AND the status right of the notch, so only the panel and the notch mask stay bright; Menu removed completely — space is a silent prefix key with no popup/hint, and space s prefills :snooze thread in this same Prompt
purpose: ask for a line of text, pick a place, run any command, or pick a snooze duration in one consistent overlay.
looks: a floating `prompt panel` (`104 ch` wide, `0 px` corners, top at `y = 104 px`, lifted surface, faint edge a step lighter on top, no shadow). Opening a prompt dims the screen body, its top-left heading, and the Top-Right Global Status Bar uniformly (`behind the prompt`), leaving only the prompt panel and the center notch mask at full brightness. Question/prefix and input line sit at the top separated by a soft `1 px` divider, with selected position/total in `quiet` at the right end, followed by candidate rows below.
states:
- blank query: question/prefix and initial answers (MRU places in `Places`, recent + all commands in `Commands`, or, prefilled with `:snooze thread `, the `snooze thread` row offering `1h` with when it lands).
- typing: text narrows the list (or previews custom snooze times live); moving the selection keeps the `current answer` among `prompt answers`.
- no match: `no match` below the input when a choice is required and none fits.
- closed: the panel disappears immediately and keys return to the screen underneath.
used on: `window.Places`, `window.Commands` (including `:snooze thread`), and other questions over `window.Screen`, as in `hosts.Attach a host`.
form: [filtered palette](design/laptop-prompt.png).

## part Card's words
purpose: say how long a thread has waited for the user, or why the work stopped, when scanning rows in `window.Places`.
looks: `waits`, or a stop's word, a centered dot, and the age in `attention`, on a thread row in `window.Places`. (Omitted from an open `chat.Thread`'s title row.)
states:
- waiting or stopped: the word and the age, not just the color.
- snoozed thread: shows `snoozed` in `window.Places` and leaves `desk.Desk` until due.
- nothing waiting: no card words; ordinary row information remains.
used on: `window.Places`; not on an open `chat.Thread` title row.

## part Allowance row
purpose: say how much an account has left and when it resets without making the user read the picture.
looks: one line of `editor text` per account above the picture, each starting with a slot for `★`, which marks the active account each host is using; with more than one host attached every row names its host the same way (`lab · fable/home`). The shares left line up in one column after `row air`, and a centered dot comes before the reset time. The row uses its line's color; the point is a lit row, with no block cursor, and `f` labels sit in the star slot.
states:
- reported: `★ lab · fable/work  87% left · resets in 4.2d`, and below it `  lab · fable/home  56% left · resets in 1.3d`.
- no reset time: `gpt/home  18% left · reset time not reported`.
- reset time passed: `gpt/home  18% left · last report before reset`.
- no allowance from this account yet: `gpt/home  allowance not reported`.
used on: `usage.Chart`.
form:
```text
★ lab · gpt/work  66% left · resets in 5.0d
  lab · gpt/home  18% left · resets in 2.1d
```

## motion An answer shows in the status bar
means: the last action has an answer; the Echo line shows in the Top-Right Global Status Bar (temporarily hiding quiet notices) without moving screen content, then clears automatically.
lasts: `echo life`, whatever keys follow; a new answer replaces the old one, and a prompt dims it with the screen.

## motion A live chime sounds
decided: 2026-12-01 · no `●` waiting lamp; single gentle chime only for live `< 1h` threads, due snoozed threads, and an allowance card blocking a live thread; an answer on the open thread chimes unless the user is looking at it
means: a thread the user was active in within the last hour just answered, or a snoozed thread or reminder is due, and `space-j` will hand it to the user next.
lasts: one chime per arrival; silent on `desk.Desk`, during `quiet`, for `away`-host cards, and while the user is looking at the answer (the window has the keyboard, a key or the pointer moved within the last 45 seconds, and the thread's newest message shows). An answer on the open thread still chimes under a stuck draft's `↑ new`, with the window in the background, or after 45 seconds without input.

## motion The ages catch up
means: relative ages change in place as the work waits, without moving the user's point.
lasts: `age beat` on thread summaries; `card age step` for the deal's words.

## motion A prompt takes the keys
means: the upper-third square prompt panel is present while it takes a choice; it covers the dimmed work instead of reflowing it.
lasts: `cut` on open, replacement, or close; otherwise `while needed`.

## rule the echo lives in the top-right status bar
when the `Echo line` answers, then it appears in the Top-Right Global Status Bar (temporarily hiding quiet notices during `echo life`) beside the mode without displacing the screen's title row.

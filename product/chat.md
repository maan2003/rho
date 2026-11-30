# chat

Every piece of work — and every personal `🔒` local note — is a flat `Thread` (optionally forked into nested tangents, `↳ N tangents`). Newest items sit at the top right under the editable `Draft`, oldest at the bottom.

## Thread layout & voices

Laid out inside the `128 ch` sheet from the `36 px` left `sheet edge` (not centered), every line soft-wrapped at `80 ch` (`0 px` square corners):
- **Top-left title row:** subject, quiet `:labels`, `🔒` if local, and active markers (`muted`, `snoozed until …`, `skipped · 14m`, `ship-it · 28m`, `main push refused · 3m`, `working`, `stopped by you`, `stuck`). Never shows model name or `waits · age`.
- **Row 1 — `Draft`:** muted teal (`marked`) with a `2 px` teal left gutter bar (`10 px` air), zero placeholder text, separated from messages by space alone. Scrolls into a borderless **Unified Tonal Canopy** (`command strip` tone across the full top zone, `0 px` text shift) when you read below, showing right-aligned `↑ new` in `attention` if unseen messages arrive.
- **Agent `Message`:** unmarked primary reading voice (`reading text`, same calm color read or unread). Quiet name line above only for a third voice (or agent short code when multiple agents speak live). No per-message timestamps, no date separators, no collapsed history, no `edited` mark (`taken back` sits quietly at the end if withdrawn).
- **User `Message`:** muted teal with `2 px` teal left gutter bar.
- **`Flash`:** ephemeral progress (`kind="flash"`) in `quiet`, kept for 20 minutes (longer while newest in the thread), earlier fresh flashes per agent folded under `+2 earlier`, then deleted everywhere. Every agent send must explicitly pick `kind="message"` or `kind="flash"` (no default).
- **Attachments in messages:** agent-attached `![alt](path)` images draw inline up to column width; attached SVGs are rendered host-side on white in rho's font; any other image URL renders as a dead link with its alt text (never fetched). Raw HTML tags and script links render as plain dead text — only fenced `Mock` blocks run.

### Multi-column strip for long messages
When a message is taller than the thread's visible height minus 2 rows, Blitz lays it into columns `32 px` apart (2 columns filling the box up to 2 `prose measure`s wide — ~`594 px` each at `1280 px`, or 1 column if 2 would be `< 520 px`). Two columns balance vertically without horizontal scroll; 3+ columns scroll sideways as a strip (height tuned down to 75% if it evens out the last column), with an `18 px` `attention` chevron + faint edge bar in the left/right margins when more columns lie offscreen.
- `h`/`l` step columns cleanly onto column edges (when stepped into a message via `enter`, `j`/`k` also flows across columns). Trackpad swipe over a column strip scrolls only that strip (never chaining into attached `Terminal`/`Desktop` panes) and eases onto column edges if released within a quarter-column.
- A `Mock` spans both visible columns at their top (or between words in 2 balanced columns). Code wraps in its column. Images up to `1.4` columns hang into the next column with text flowing beside them; wider standalone images span both columns; images among words or in the last column shrink to column width.

## Thread keys (asymmetric item-level model)

- **Open rule:** (1) full-text match from `Places` jumps to that line; (2) unseen message/edit opens on the message column at top `Draft`; (3) otherwise restores scroll as left. Dealing always lands on the message column.
- **`Draft` (`Write`, full Helix):** `i`/`A`/`o` edits in `INS`; `enter` sends (`ctrl-enter` alias; accepts completion when `:token` popup is open); `shift-enter` inserts a newline (`o`/`O` in `NOR`); `escape` drops to Helix `NOR` inside `Draft`; `j` past Draft's last line steps down onto message 1; `ctrl-d`/`ctrl-u` scrolls history without leaving `Draft`.
- **Messages (`Read`, item-level):**
  - `j`/`k` — step between `Draft` and `Message` items (`gg`/`G`, `ctrl-d`/`u`, `ctrl-b`/`f` scroll)
  - `h`/`l` — step columns on the focused multi-column `Message`
  - `y` / `>` — copy or quote the focused `Message` whole
  - **`enter`** — step into the focused `Message` (read-only Helix cursor inside just that message for `v`/`w`/`y`/`>` exact selection, or edit entry on a `🔒` local thread); single **`escape`** steps back out
  - **`f`** — single-key home-row hint labels over every target in view (links → `browser.Page`, folded quotes / `+N earlier` → toggle, `↳ N tangents` → open tangent, `Mock` buttons/inputs)
  - `/`, `?`, `n`, `N` — search (echoes `search wrapped` on wrap)
- **Attached `Terminal` / `Desktop` panes:** **`alt-h` / `alt-l`** (from any mode) or sideways swipe outside a column strip slides over and back, landing safely in `NOR`.

## Replying & live message slot

- Every subscribed agent/swarm in the thread reads your reply (mid-turn delivery handled by the host harness; no addressee). If an agent is `stopped` or `failed`, replying wakes it in its own workset & runtime; on a refused start, replying retries with any corrected directives overriding the failed ones.
- Each agent gets **one live `Message` slot** since your last message (to update it, the agent edits that message; progress goes in `kind="flash"`). Once you reply, answered messages freeze.
- New messages land below the `Draft` without jumping the view. Offline replies queue locally and settle the card on this device (if later refused by the host, the card returns and the reply stays marked `not sent` with `write reply again` in `Commands`). Remote agents can search remote work messages (never `🔒` local threads).

## `Mock` (interactive HTML islands)

Sandboxed Preact/Boa islands embedded inside agent `Message`s (or `Flash`es) for decision decks, visual labs, forms, controls, or charts.
- **Styling & watchdog:** inherits thread colors, font, and control/table styles unless self-styled. Stopped after `2 s` continuous busy (`mock stopped: busy for more than 2 s` or `mock stopped: it failed`), keeping its last drawing frozen and inert. Mocks inside lists/quotes render as code.
- **Interaction:** `f` or click triggers a button (keeps focus ring in `NOR`; `enter` re-presses, `escape` clears ring) or focuses an input field. Inputs use **plain browser typing (no Helix)**, `tab`/`shift-tab` cycles strictly inside that mock (never jumping to Desk), single `escape` exits straight to `NOR` (`i` always goes to `Draft`, `enter` re-enters a ringed mock field), and the top-right mode badge reads **`MOCK`** (never `INS`) so an island can never impersonate a rho prompt.
- **Talk-back & lifecycle:** agent-authored islands can send structured events directly back to their own originating agent/thread (on click or from background JS, no special cases). **The island's JS runtime is killed immediately when you switch to another thread.** Island events do **not** clear a waiting card (reply or verdict settles it).
- **Strict isolation:** no network, files, file pickers, clipboard, links, other threads, `🔒` local threads, or privileged rho verbs (`allow main pushes`, SSH). Disabled/read-only on untrusted external messages.

## Starting threads, `:labels` & `:tokens`

Press `i` on `Desk`, `ctrl-alt-m` anywhere, or `fork thread` to open a **real unsent `Thread`** in `INS` (multiple unsent threads allowed; shown with `unsent` and `unsent:` in `Places`; disappears if left empty or with only auto-carried labels).
- **`ctrl-alt-m`** from a remote thread pre-fills its **repo labels only** (never swarm labels); from a `🔒` local thread it opens a blank remote thread carrying nothing. **`fork`** carries all labels and inherits `🔒`.
- **One unified `Label` namespace:** `:rho` (binds a host repo/dir), `:roboman` (binds a standing swarm/actor), or plain tags — freely composable (`:roboman :rho`). Omitting a swarm label starts a fresh isolated agent automatically. Labels carry **no channel history**.
- **Four reserved value directives:** `:repo <url-or-path>`, `:dir <path>`, `:model <runtime>`, `:host <name>` (these four names can never be auto-registered as labels). Using `:repo` silently auto-registers a short label from the repo basename (`:org/name` on collision with another repo or swarm) and echoes `started · :tide`.
- **Plain-prose-only rule:** `:tokens` complete, highlight (`marked` known, `attention` amber if unknown, including unknown `:model`/`:host`), and act **only in user-typed plain Draft prose** — never inside `> ` quotes, code spans/fences, or pasted text. Sent text keeps its words verbatim.
- **Unknown typo protection:** unknown `:tokens` never mint labels. On a fresh unsent thread, first send with an amber token pauses once and echoes `unknown :rhoo · enter again sends as words`.
- **Multi-host resolution order:** `:host` > swarm label's host > repo label's host > parent thread's host > first-attached host. Colliding labels across hosts complete as `:rho@lab`. An `away` resolved host queues and never silently reroutes.
- **Housekeeping:** `list labels`, `rename label`, `remove label`, `rename thread`, `tag thread`, `untag thread` in `Commands`.

## Decided & rejected

- **Decided (2026-11-30):** Real unsent threads + unified composable `:labels` + 4 reserved directives (plain prose only); asymmetric item-level `Thread` (`j`/`k` items, `h`/`l` columns, `enter`/`esc` dive, `f` hints); `enter` send / `shift-enter` newline; `Mock` talk-back with teardown on thread switch, `MOCK` badge, no card-clear; explicit `kind="message"|"flash"`; `36 px` left `sheet edge`; multi-column strips; attached images/SVGs; no `edited` mark.
- **Rejected:** `Project` containers/wizard; `Write an idea` (`to:`/`in:`/`on:`) screen; single-slot draft on Desk; Slack-style channels; `Private reply` (`alt-r`); `enter`-on-message opening transcript; per-message ages, date separators, and history folding; `write thread again` (replaces with unified reply-to-retry on failed placeholder); inline `:ship-it` in draft text; oldest-first order; `## proof` / `## recap` templates; addressed replies.

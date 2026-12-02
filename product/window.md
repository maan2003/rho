# window

The one window that every screen sits in: one screen at a time, the line at the top that says where the user is, and the ways to reach any place, any command, and the next waiting card by keys.

## bet One window becomes the operating system
instead of: rho beside a terminal, a browser, and other apps on the laptop.
serves: Reach anything.
because: everything the user does should be a place with the same keys and the same way to switch; terminals, desktops, and the browser come inside, and what the user uses most becomes a place of its own.
costs: what has no place yet is reached through a terminal, the browser, or an agent.

## concept Screen
decided: 2026-11-30 · asymmetric item-level key grammar (`Write` Helix `Draft`, `Read` item-level `j`/`k` + `h`/`l` columns + `enter` in / `escape` out + `/`/`?` + single-key `f` hints, `alt-h`/`alt-l` thread panes arriving in `NOR`, `Guest` raw input until `escape` with `MOCK` badge for Mock inputs, `Prompt` single-line input)
purpose: show one thing at a time, so the user is never looking at two things that compete for them.
principle: the user opens a `chat.Thread` from the desk; `tab` returns to the desk, and `space` then `f` + `enter` flips straight back to the place they were in before.
sees: the screen's own content filling 100% of the window from `y = 0` (reserving space for the center `#000` notch mask and Top-Right Global Status Bar; raw guest surfaces like Terminal/Browser/Desktop start below the `32 px` top row with a quiet rho title row at top-left); nothing else around it.
does:
- places `space` then `f`: open `Places` (most recently visited places first, never `desk.Desk`; `enter` with nothing typed flips to the previous place)
- commands `:` (or `ctrl-shift-;` from a raw place or while typing): open `Commands`
- deal `space-j` (or `ctrl-j` in `NOR` or while typing): deal the next waiting card, as `deal.Card.deal`
- close `q`, or `ctrl-shift-backspace` while typing: close this screen and return to the previous recent place (or `desk.Desk`); on a thread's attached `Terminal`, `Desktop`, or `:log`, returns to the thread's message column
- close and deal `space-shift-j` (or `ctrl-shift-j` in `NOR` or while typing): close this screen and deal the next card after the one closed; the place the close uncovers is neither skipped nor dealt again on its own account. A prompt takes these chords as keys of its own line, and a raw place's live input gives them to its guest (`raw places share one dual-escape model`).
- desk `tab`: go to `desk.Desk`; on the desk, return to the previous place
- new thread `space` then `n` in `NOR`, or `alt-n` from anywhere (while typing and in a raw place too): open a fresh unsent `chat.Thread` with a blank `chat.Draft`, as `chat.Start a thread`
- prefix `space` in `NOR`: silent Helix prefix key with no popup menu or delayed hint (`space f` opens `Places`, `space n` opens a fresh unsent thread, `space u` undoes the last sealed verdict, `space m` mutes and `space s` snoozes any open thread, `space d` marks a waiting or skipped thread done; on an allowance `needs you` card on `usage.Chart`, `space s` snoozes until reset). Every action (and its key) is discoverable in `Commands` (`:`).

Navigation has no linear back/forward history stack: the user moves purely by `Places` MRU (`space` then `f`), `desk.Desk` (`tab`), and `deal.Card.deal` (`space-j`). The desk is reached by `tab` or by name and never takes a recent slot, so from Thread A, `tab`, `tab`, then `space f` and `enter` flips to Thread B, the place before A, never back to the desk. Each open screen keeps its own scroll position when revisited. While a host is still connecting after a restart, a host-backed screen shows its locally cached view or a connecting placeholder instead of being discarded. Returning after more than ten minutes opens the desk; see `desk.a cold return opens the desk`.

At the OS keyboard layer (`keyd`), logical gestures map to unused function keys so they work globally without colliding with typing: `space-j` (hold `space` + `j`) → `f20`, `space-shift-j` (hold `space` + `shift-j`) → `f16`, and `physical-escape` (physical `escape` key, forwarded as literal `escape` to a guest) → `f9`, while tapping `space` sends `space` (the `NOR` prefix key) and tapping `capslock` sends `escape` (rho `NOR`). Note on the user's keyboard setup: `keyd` uses a tuned `lettermod(movement, space, 95, 150)` home-layer hold that already handles typing rollover cleanly in daily use, so hold-`space` chords are intentional and reliable even in `INS`; reviewers should treat OS-level `keyd` rollover as solved. Code keeps one explicit constant table mapping these logical gestures to their key symbols so every binding stays readable. `space-j` and `space-shift-j` work globally, including from raw live places; other `space+` OS keys stay unbound.

Every screen is composed of four surface kinds (`index.md` `One grammar of keys, not an app`):
- **`Write`** (`chat.Draft`): a full Helix editor with selections, motions, modes, `/`/`?` search, and undo/redo (`enter` sends, `shift-enter` inserts a newline; `j` past the last line moves down onto the first message).
- **`Read`** (`chat.Thread` messages, `agents.Log`, `usage.Chart`): item-level navigation — `j`/`k` steps items (`Draft` ↔ `Message`s, log lines, account rows), `h`/`l` steps multi-column pages, `ctrl-d`/`ctrl-u`/`gg`/`G` scroll, `enter` steps into the focused item (read-only Helix selection inside one message, expanded payload in `:log`, edit entry in a `🔒` local thread, switch account on `usage.Chart`) and single `escape` steps back out, `/`/`?` (`n`/`N`, echoing `search wrapped` on wrap) searches, `]e`/`[e` jumps errors, and single-key **`f`** opens home-row hint labels across every interactive target in view (links, folded quotes, tangents, `chat.Mock` controls).
- **`Guest`** (`browser.Page`, `agents.Terminal`, `agents.Desktop`, and a focused `chat.Mock` input): live raw keys until `escape` returns to rho `NOR` (a `Mock` input is plain browser typing with no Helix, `tab` stays inside the mock, and the top-right mode badge reads `MOCK` rather than `INS`).
- **`Prompt`** (`Places`, `Commands`, follow-up questions): single-line input with completion (`escape` cancels, `ctrl-u` clears, `ctrl-w` deletes a word, `ctrl-a` goes to start).

Verdict chords on `space`: `space m` (mute) and `space s` (snooze/reminder) work on **any** open `chat.Thread` (remote or `🔒` local, waiting or not, and on its horizontal `Terminal`/`Desktop` attachments or `:log` in `NOR`). `space d` (done) requires a waiting or skipped thread (else echoes `not waiting here`). On `usage.Chart` while an allowance `needs you` card is active, `space s` snoozes it (typing `until reset`). Non-card screens (`desk.Desk`, `browser.Page`, and `usage.Chart` with no allowance card) accept `space f` and `space u` only.
rejected:
- maintaining a flat character cursor walking continuously across rendered HTML messages, images, and mocks · 2026-11-30 · replaced by asymmetric item-level `Read` (`j`/`k` items, `h`/`l` columns, `enter` in / `escape` out for rare exact-text selection, single-key `f` hints)
- a separate `DRAFT` sub-mode or double-`escape` to leave `Draft` · 2026-11-30 · `Draft` is simply sibling #0 above the messages; `j` off its last line steps down onto message 1
- `space a` / `space x` push approve/deny chords · 2026-11-30 · replaced by `allow main pushes` (`ship-it`) leases via `Commands`
- a `window.Menu` popup grid or delayed `which-key` hint on `space` · 2026-11-27 · `Commands` (`:`) is the single complete directory
- a linear back/forward history stack (`ctrl-k` / `ctrl-j` / `f21`) · 2026-11-26 · pure MRU `Places`, `Desk`, and `Deal` never trap the user

## rule raw places share one dual-escape model
when the user is in a `Guest` surface (`browser.Page`, `agents.Terminal`, `agents.Desktop`, or a focused `chat.Mock` input), then live input sends ordinary keys (including `space`, and in `browser.Page`, `agents.Terminal`, and `agents.Desktop` also `ctrl-j`, `ctrl-shift-j`, and `ctrl-shift-backspace`) straight to the guest without leaking reserved window chords; pressing `escape` always drops the screen into rho `NOR`, where `space` (`f` places, `u` undo, plus thread verdicts on a thread's attached `Terminal`/`Desktop`), `tab`, `q`, `:`, and `ctrl-j` work identically across every place (`i` or clicking returns to `INS` on `Terminal`/`Desktop`/`Page`, and `enter` re-enters a ringed `Mock` control); pressing `physical-escape` forwards a literal `escape` to the guest; `alt-h` / `alt-l` slides between a thread and its attached `Terminal`/`Desktop` panes from any mode; `ctrl-shift-;` opens `Commands`, `alt-n` opens a fresh unsent `chat.Thread`, and `space-j` / `space-shift-j` deal directly in one step. When a guest dies (mock stopped at 2 s, message edited, or flash expired), keys stay inert until `escape`; a terminal whose program exited, and a terminal or desktop whose connection dropped, drops to `NOR` by itself, so the next key is rho's and nothing typed after the drop reaches the guest when it is back.
rejected:
- separate per-place exit chords (`ctrl-shift-f9/f10/f11` in Browser, `ctrl-shift-n` in Terminal, `space` hijack in Desktop) · 2026-11-26 · broke muscle memory and typing spaces into remote apps

## concept Edge-stuck excerpt
purpose: let the user keep working in `chat.Draft` while scrolling through older messages in the thread.
principle: the user scrolls down to read an old `chat.Message` while typing a `chat.Draft`; the draft remains editable at the top edge inside its borderless canopy, with history below it.
sees: the `chat.Draft` as ordinary row-1 text while at the top; once scrolled past, it sits at the top edge inside `design.Draft`'s unified tonal canopy (up to half the window; scrolling inside if taller).
does:
- scroll the history `ctrl-u`, `ctrl-d`: move the message history beneath the draft without leaving `Draft`

## concept Status line
decided: 2026-11-28 · no frame-owned left ear; active screen content fills 100% from y=0 and reserves space for only two global top overlays — center square `#000` notch mask and the borderless Top-Right Global Status Bar (echo, active focus, degraded host notices, quiet NOR / font-color-only teal INS — NO `●` waiting lamp) on the screen's own surface, so the top row is one seamless band split only by the notch; a prompt dims the status with the screen; no model name or waits·age on open Thread
purpose: keep global rho status in the free top-right space next to the laptop's physical notch without adding a full-width chrome bar; each screen owns the entire canvas (including top-left beside the notch) as its own content.
principle: the user opens a thread that asks for them; the thread itself renders its subject and quiet labels in the top-left content zone (`Fix the flaky retry clock test  :rho`), the center frames the physical M2 notch in square `#000`, and the Top-Right Global Status Bar stays calm with `NOR` on the thread's own surface; they say done, and for a few seconds the Top-Right Global Status Bar reads `done: Fix the flaky retry clock test  NOR` without touching the screen content.
sees:
- **Screen content (`100%` from `y = 0`, reserving the center notch and top-right bar):** each screen renders its own top-left title row and page markers directly as content (such as a `chat.Thread` subject, quiet `:labels`, `🔒` if local, and `muted` / `snoozed · 2h` / `reminder · tomorrow 09:00` / `ship-it · 28m` / `working` / `stopped by you` / `cancelled` / `interrupted` / `stuck` / `allowance empty` markers; `desk.Desk` `desk · N wait · M skipped`; `agents.Log` title + runtime; raw guest surfaces — `browser.Page`, `agents.Terminal`, `agents.Desktop` — start below the `32 px` top row under a title row like any other screen's). Every title row starts on the `design.heading edge` and, when it runs short of room before the notch, its title gives way first, cut with `…`. Because it is content, opening a `Prompt` dims it automatically along with the rest of the screen. While a `chat.Thread`'s draft is stuck, the thread lifts its whole top zone into one borderless canopy (see `design.Draft`). On `chat.Thread`, omits the model name and redundant `waits · 4m`.
- **A terminal's face:** while an `agents.Terminal` is in view, in `NOR` and `INS` alike, the whole window is set in the terminal's own monospace face — its title row, the Top-Right Global Status Bar, and any `Prompt` — so the page reads in one face.
- **Center overlay:** a solid square black mask framing the hardware camera notch so the top edge stays clean square geometry (`0 px` corners), manually toggleable via `toggle notch mask` in `Commands` (when off, the black rectangle disappears cleanly; the choice is kept across restarts).
- **Top-Right Global Status Bar (full right width from notch to edge, no field or border of its own):** its words lie on whatever the screen paints there — the `design.reading surface`, or a stuck `chat.Thread` draft's canopy — and a `Prompt` dims them with the screen, leaving only the prompt panel and the notch mask bright. It holds the transient echo line (temporarily hiding quiet notices during its 4s life, but never the active dealer focus or a red `needs you`; full recent history via `show messages` in `Commands`), active dealer focus (`focus :rho`, `quiet 32m`), exception-only host/runtime notices (`<host> away` or `<host> · <provider> stuck · N` calmly in quiet, turning red only for `needs you` or an `away` host needed by the screen in view), and the true input mode (`NOR` quiet, `INS` teal font color only — no background pill, `MOCK` while typing inside a `chat.Mock` input). There is no `●` waiting lamp.

A single gentle chime sounds only when a **live thread** (one the user wrote in within the last hour), a **due snoozed thread** (remote or `🔒` local, live for the hour after the user is back if it came due while they were away), or an **allowance `needs you` card blocking a live thread** arrives — matching the priority boost so pressing `space-j` immediately opens what chimed. It stays off on `desk.Desk`, while dealer focus is `quiet`, and for cards from `away` hosts. It also stays off while the user is looking at the answer: the window has the keyboard, the user has touched a key or the pointer within the last 45 seconds, and the thread's newest message shows in its message column. So an answer to the thread on screen still chimes when it lands under a stuck draft (`↑ new`), when the window is in the background, or when the user has stepped away from the keys. There are no cold-backlog chimes (`24m`/`38m`) and no always-on `●` waiting lamp.

An `away` host is a normal everyday state: the window reconnects quietly in the background without flashing a red ticking counter across every screen, and a host going away is never echoed; it shows only as the calm `gpu-box away` notice. Only a host in `needs you` state (waiting for a security key touch, device enrollment, a refused ssh login or trust, or a host speaking another rho version), or an `away` host needed by the screen currently open, shows in red.

## concept Places
purpose: reach any place or remembered words in one prompt, and flip between recent places via pure MRU.
principle: the user presses `space` then `f` and hits `enter` to bounce back to the previous place, or types `clock` and sees both `Flaky clock test` and a message line mentioning a clock; picking the message jumps straight to that line.
sees: with nothing typed, recent places in pure MRU order (leaving out the current place and `desk.Desk`, which `tab` reaches and typing `desk` finds; including any newly started or unsent `chat.Thread`), then what waits. As the user types, best matches first across places and full-text matches. Searchable places are `chat.Thread` (both remote work threads and `🔒` local private threads) by subject and `:labels` (choosing a `:label` scopes `Places` to matching threads), `browser.Page`, `browser.Bookmark`, and `usage.Chart`. Worksets, raw `:log` streams, and thread-attached `Terminal`/`Desktop` surfaces do not clutter global `Places` search. A thread row shows its subject (`🔒` prefix if local), a quiet `away` right after it while its host is away (as on `desk.Desk`), its `deal.Card` words when it waits (`unsent` for an unsent thread, `queued` for a started thread its host has not taken yet, `stuck` when retrying an unreachable model, `allowance empty` when its Claude account has no allowance left) or the latest words otherwise (a `🔒` thread's words skip its title line), then its quiet `:labels`, such as `Clock soak on the A100s  away  waits · 2.2h  :tide@gpu-box`; the columns line up across every row in the list, not only those shown, so they hold still while scrolling, with two spaces of air between them. A full-text match row, one per matched message or line, is headed by where it is (`Message · <subject> · <labels>`) and shows the matched snippet under it, indented `2 ch`, as read, without Markdown marks such as backticks (in `about ·` lines too), led by `…` from shortly before a match far along its line; a line its own place's row already shows is not listed again. Among equal matches, the waiting thread comes first, then the most recently active. The current place ranks last among matching places. Every draft on this device, of an unsent thread or a half-written reply, is searched alongside message history (with the current thread's draft first); a draft match is headed by the thread it belongs to (`Draft · Flaky clock test · :tide@lab`, `Draft · 🔒 Clinic paperwork`). Commands never appear in `Places`.
does:
- open `space` then `f` in `NOR` (on any screen, including `desk.Desk` and escaped `Guest` surfaces): open the places prompt; the screen underneath does not see the keys
- search: match every typed word anywhere in a row, in any order, and mark the matching letters; search the full text of threads (including `🔒` local threads) alongside place names. A query starting with `/` searches message text only; `local:` / `note:` narrows to sealed local private threads; state prefixes `working:`, `stopped:`, `stuck:`, `unsent:`, `muted:`, `skipped:`, `snoozed:`, and `ship-it:` filter threads by state; choosing a `:label` (`:rho`, `:roboman`) scopes the prompt to matching threads. The rows follow every keystroke without a pause the user can feel, on a history of ten thousand messages
- choose `up`, `down`, `ctrl-p`, `ctrl-n`, or click a row: move through or pick rows, wrapping at both ends without changing the typed words
- open `enter` or click: open the chosen place; opening a full-text match jumps directly to that matched message or line (otherwise a thread opens by `chat.Thread.open`'s single rule, always on its message column: at the top with focus on message 1 if unseen messages arrived, else as left). With nothing typed, `enter` opens the top MRU place when there is one
rejected:
- listing `:worksets`, `agents.Workset`, or thread-attached terminals/desktops in global `Places` · 2026-11-30 · threads are the unit of work; attached tools live on the thread's horizontal strip and `:log` is one command away
- mixing places and commands in one `:` prompt · 2026-11-26 · splitting `space f` (`Places`) and `:` (`Commands`) makes both safer and sharper
- object→action (`tab`) menus on rows in `Places` · 2026-11-26 · open the place to act on it

When nothing matches, `Places` offers no fallback rows. Nothing acts on a row before it is chosen.

## rule work has words before the agent writes any
when an agent works in a `chat.Thread` and has not written since the user did, then the thread's row in `Places` reads `working` (while its host is away, its row shows only the `away` tag and does not say `working`, nor does `working:` list it), or the first line of the agent's newest fresh `chat.Flash` when it has one; the word goes away when the agent stops or the thread waits.

## screen Places
decided: 2026-11-27 · upper-third floating 104ch square panel (0px corners, dimmed backdrop); clean labels; show keybinding flush-right if a place has one
answers: where can the user go, or which remembered line do they mean?
shows:
- the query in the upper-third `104 ch` square `Places` prompt (and active `:label` or state filter scope, if set), with the selected position and total at its right end
- the `Places` rows in match order, with clean titles (`🔒` for local threads), `deal.Card` words or latest words on thread rows, matched snippets on text matches, and a quiet flush-right keybinding if a place has one (e.g. `tab` on `desk`)
states:
- empty: an empty query lists recent places in MRU order (leaving out the current place and the desk), then what waits, from any screen, `desk.Desk` included; a query with no match shows `no match`
- loading: `searching…` if the text search is still running and no named rows match yet; `enter` then waits for the search and opens its top row
- partial: named matches appear while the text search is still running
- error: not agreed
- full: the rows that match the query
keys:
- `enter` or click: `Places.open`
- `up`, `down`, `ctrl-p`, `ctrl-n`: `Places.choose`
- `escape`: `Prompt`
starts: `Go to something by name`
captures: [message search](design/laptop-prompt.png).

## concept Commands
decided: 2026-11-30 · upper-third floating 104ch square panel (0px corners, dimmed backdrop); complete directory of EVERY action in rho with shortcuts flush-right; retired project/shell/diff/push-card/notes-list commands; added `open log` (`log`), `allow main pushes` (`ship-it`), `revoke main pushes`, `new local thread` (`new note`)
purpose: run any rho action by natural name or intent, with inline targets/arguments, live context/previews, and discoverable keybindings, without ever colliding with place names.
principle: the user presses `:` and types `ship` — seeing `allow main pushes · rho · 30m` — or types `log` for `open log`, or presses `space s` to open `:snooze thread ` with live resolved timestamp previews.
sees: with nothing typed, recently run commands pinned at the top, then **every** action in rho. Each command has a flat, natural verb-noun name with an explicit object noun (such as `deal next`, `close and deal`, `done`, `mute`, `unmute`, `snooze thread`, `unsnooze thread`, `undo`, `open places`, `open desk`, `close screen`, `show messages`, `toggle notch mask`, `open log`, `filter log`, `open thread`, `allow main pushes`, `revoke main pushes`, `compact agent`, `reset agent cache`, `rewind agent`, `stop agent`, `cancel agent request`, `resume interrupted threads`, `set agent runtime`, `rename thread`, `fork thread`, `discard thread`, `tag thread`, `untag thread`, `new thread`, `new local thread`, `write reply again`, `quote message`, `send message`, `drop images`, `create label`, `list labels`, `rename label`, `remove label`, `set dealer focus`, `clear dealer focus`, `attach host`, `detach host`, `list hosts`, `list gccp agents`, `approve gccp agent`, `remove gccp agent`, `list devices`, `revoke device`, `open terminal`, `new terminal`, `open desktop`, `draw on desktop`, `back to live`, `open page`, `copy page address`, `bookmark page`, `remove bookmark`, `switch claude account`, `open usage`, `pair device`, `show secret phrase`, `upload performance report`, `quit`) — never breadcrumb prefixes and never vague generic names. Each row shows the resolved target and current value (or live resolved snooze timestamp preview) from context, plus its key sequence quietly flush-right whenever it has one. Weighted aliases match natural intent (`ship-it` → `allow main pushes`; `log` → `open log`; `kill` → `stop agent` / `cancel agent request`; `model` → `set agent runtime`; `new note` → `new local thread`; `snooze` → `snooze thread`; `wake` / `unsnooze` → `unsnooze thread`; `focus` / `quiet` / `dnd` → `set dealer focus`). Places and message text never appear in `Commands`.
does:
- open `:` in `NOR`, or `ctrl-shift-;` from a `Guest` surface or while typing: open the commands prompt; the screen underneath does not see the keys
- search: match typed words against command names and weighted aliases/synonyms, ranking stronger intent matches first and marking matched letters
- run with inline target or argument `enter`: typing a target override or value right after the command runs it in one shot without a follow-up `Prompt` (such as `:ship-it 2d`, `:model sol-medium`, `:stop agent clock`, `:focus rho`, `:quiet 45m`, `:rename Fix clock race`, `:snooze 3h`, `:open https://…`); context target is the default shown on the row, and typed target words override it; a command said whole (its name or a whole alias) keeps its line even when the words after it find no place, so `:open terminal eng-xwso` reads `open terminal eng-xwso  no place matches` (`finding…` while it looks) and `enter` echoes `open terminal: no place matches eng-xwso`, never running on the place in view or becoming another command; omitting a required target or value opens the completion `Prompt`
- choose `up`, `down`, `ctrl-p`, `ctrl-n`, or click a row: move through or pick rows, wrapping at both ends without changing the typed words
- quit, from `Commands`: close the rho window
rejected:
- breadcrumb prefixes (`agent ›`, `project ›`, `hosts ›`, `usage ›`) · 2026-11-26 · flat verb-noun names with weighted aliases are faster to type and remember
- hiding commands behind screen-specific context · 2026-11-26 · commands stay globally reachable in `Commands`

## rule commands are global
when the user opens `Commands` from any screen, then commands are never hidden merely because of which screen is open; if a command's target (such as a `chat.Thread` or `agents.Agent`) is unambiguous from the current screen it shows and uses it by default (unless the user overrides it inline), and otherwise marks the row `pick …` and opens a `Prompt` to ask for it.

## screen Commands
decided: 2026-11-27 · upper-third floating 104ch square panel (0px corners, dimmed backdrop); all actions live here with shortcuts flush-right
answers: what action can the user run here or globally, and what key triggers it?
shows:
- the query (and any prefilled command like `snooze thread ` or inline target/argument) in the upper-third `104 ch` square `Commands` prompt, with the selected position and total at its right end
- matching command rows in match order, each with its flat verb-noun name, visually distinct parsed inline target/argument, live target/current value or resolved snooze timestamp preview, and quiet flush-right key sequence
states:
- empty: recently run commands at the top, followed by all commands; a query with no match shows `no match`
- loading: none; command list is local and instant
- partial: none
- error: invalid inline argument echoes the reason and keeps or reopens the prompt
- full: matching command rows
keys:
- `enter` or click: `Commands.run with inline target or argument`
- `up`, `down`, `ctrl-p`, `ctrl-n`: `Commands.choose`
- `escape`: `Prompt`
starts: `Run a command I rarely use`

## concept Prompt
purpose: ask the user for one line of text, with completion, so a question never needs a dialog.
principle: the user runs `detach host` from `Commands`; the prompt line reads `detach host:` and lists the hosts; they press tab to complete one and enter to detach it.
sees: the question, such as `detach host:` or `runtime (sol-medium):`, the text typed so far, and below it the answers that fit, each with a word on what it is that typing also matches (`opus-high  claude · high effort · host default`, `sol-high  rho · high effort`).
does:
- answer `enter`, or click a row: take the highlighted answer, or the text typed
- next and previous `ctrl-n`, `ctrl-p`, or the arrows: move through the answers, wrapping at both ends
- delete word `ctrl-w`: delete the word before the cursor
- start of line `ctrl-a`: move to the start without changing the text
- clear `ctrl-u`: clear the line
- complete `tab`: put the highlighted answer into the line
- cancel `escape` or `ctrl-g`: close the prompt and change nothing

A prompt for a secret, such as the phrase that pairs devices, shows what is typed or pasted like any other prompt. Only rho's history of what was typed at prompts keeps nothing of it.

## flow Go to something by name
runs: 100 a day
day: Reach anything.
when: the user knows the place they want, wants to flip to their last place, wants to check active/muted/skipped work, or remembers words from a thread
want: reach it by typing what they remember (or in one `enter` for the last place)
so that: they never hunt through lists for it
steps:
1. the user opens `Places` with `space` then `f`
2. the user types part of the name or remembered words (or presses `enter` immediately for the previous MRU place)
   - if they choose to narrow the search, the user adds a prefix (`/`, `local:`, `note:`, `working:`, `stopped:`, `stuck:`, `unsent:`, `muted:`, `skipped:`, `snoozed:`, `ship-it:`) or picks a `:label` (`:rho`, `:roboman`) to scope to matching threads
3. the user opens the match with `Places.open`; a full-text match jumps straight to the matched message or line
system: keeps pure MRU recents, ranks matches by what the user typed, searches thread messages alongside places, filters by state prefix, and jumps to the matched line on full-text open.
user: the name, state filter, or words they remember.
cases: two threads with the same subject under different labels; the user remembers a line deep in a long thread; checking `working:` or `skipped:` threads; finding a `🔒` local private thread with `local:` / `note:`; bouncing between two places via `space f` + `enter`.

## flow Run a command I rarely use
runs: 5 a day
day: Reach anything.
when: the user wants an action such as granting a main push lease, opening `:log`, steering an agent, managing a label, focusing the dealer, attaching a host, or opening a terminal
want: say what they mean and run it (optionally overriding the target or passing an argument inline)
so that: the user does not need to remember a key, a hierarchy prefix, or be on a specific screen first
steps:
1. the user opens `Commands` with `:` (or `ctrl-shift-;` while typing or in a `Guest` surface)
2. the user types a few letters of the command or an alias (optionally followed by an inline target or argument like `ship-it 2d`, `model sol-medium`, `stop agent clock`, `focus rho`, or `quiet 45m`)
3. the user presses `enter`; the command runs against the live target shown on the row
4. if the command still needs a target or value, the user answers the `Prompt` that follows
system: keeps commands globally available in `Commands`, ranks weighted aliases by intent, shows live targets and current values on rows, visually splits command from inline target/argument, and remembers recent commands at the top of an empty `:`.
user: the command's name or alias, and any target or argument it needs.
cases: running `ship-it` or `open log` from a thread; typing `kill` and choosing between `stop agent` and `cancel agent request`; passing `:rename Fix clock race` inline.

## rule a prompt takes the keys
when a `Prompt` (`Places`, `Commands`, or a follow-up question) is open, then every key goes to it, and the `Screen` under it does not move until it closes.

## flow Report a slow window
runs: 1 a month
day: Keep the work moving.
when: the window stutters or freezes for a moment, and the user wants it fixed
want: send what it was doing to a place an agent can read
so that: an agent can find the cause without the user having to put it into words
steps:
1. the user opens `Commands` and chooses `upload performance report`
2. the echo line reads `uploading a … KiB performance report to …`, then `performance report stored on … at …`
system: keeps a record of the last half minute of how the window drew and what it worked on, all the time; sends it to the attached host whose name comes first.
user: the moment to send it, soon after the stutter.
cases: no host attached, where the echo line reads `performance report: no host is attached`

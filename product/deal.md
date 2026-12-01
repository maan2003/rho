# deal

The deal hands the user the one thing that wants them most. The usual answer is a reply; when there is nothing to say, the user says done.

## bet The deal, not an inbox
instead of: a list of unread things the user scans from top to bottom and marks read.
serves: Know what wants them, and where they were.
because: between two places the user has a minute and no memory of what asked; dealing hands them the next thing to answer, and the product remembers the rest.
costs: the `desk.Desk` shows only the top rows; the rest wait behind `space-j`.

## journey Back from an hour elsewhere
goal: the user clears what wants them and gets back to their work.
starts when: the user looks up after an hour in a terminal or a page.
steps:
1. the user glances at what waits on `desk.Desk`, `desk.Glance at what waits`
2. the user clears it, `Clear what waits`
3. the user types the name of the place they want in `window.Places` (`space` then `f`) or hits `tab`
done when: nothing waits and the user is back in the place they want, as they left it.
day: Know what wants them, and where they were.

## concept Card
decided: 2026-12-01 · keep `+0.5/h` backlog aging; strong priority boost + single gentle chime for live `<1h` threads, due snoozed threads (remote or `🔒` local), and allowance cards blocking a live thread (one chime per account) (so `space-j` right after a chime always deals what chimed); drop `●` lamp, 24m/38m cold chimes, staged push cards, and separate note-card kind; `space-j` on a card in view is a persisted sealed time-limited `done` through the last seen message (a waiting thread with an unfinished `Draft` deals after live cards and ahead of every other waiting card, and skips like any other card; breaks & resets backoff ladder on any new message/edit/reply; dwell-aware backoff `<3s` → `5m`, read → `20m → 40m → 60m → 120m` max `2h`; leaves waiting pile with quiet `· N skipped`; undoable via `space u`); single per-account runtime `needs you` card for empty allowance (snoozable until reset); `needs you` causes pass through `focus <label>`
purpose: put what wants the user in reach, without making them scan an inbox.
principle: an agent asks whether a test can use a separate clock; the deal opens the thread at its top `chat.Draft` and newest message, the user replies, and its card goes away.
sees: the `chat.Thread` subject (`🔒` if local), optional `:labels` (`:rho`, `:roboman`), and since when it waits, `waits · 2h` or a work failure `failed · 1h` (or a single per-account runtime allowance notice such as `claude/work allowance empty · 14 threads wait`); open, the `chat.Thread` (including `🔒` local private threads whose snooze came due) or `usage.Chart` for an empty allowance.
has:
- one `chat.Thread` (remote work thread or `🔒` local private thread) — or one runtime `needs you` cause (such as an empty Claude account allowance opening `usage.Chart`)
does:
- deal `space-j` (or `ctrl-j` in `NOR` or while typing): open the top card matching the active dealer focus (strictly respecting `focus <label>` and `quiet <duration>` — during `quiet`, opens Desk or echoes `quiet <remaining>`). If a waiting card is already in view, `space-j` **skips** it as a persisted sealed time-limited `done` through the last message seen in the message column: any newer message, real edit, or reply breaks through immediately and resets the backoff ladder; while unchanged, it leaves the waiting pile (counted quietly as `skipped`, showing `skipped · 14m` if revisited, undoable with `space u`) for a dwell-aware backoff — `5m` on a quick glance (`< 3s` visible on screen), or `20m → 40m → 60m → 120m` (capped at `2h`) on repeated skips after reading (`≥ 3s` visible) — and echoes `skipped (20m): Flaky clock test`. A thread holding an unfinished `chat.Draft` skips the same way, and its draft stays as it was. A card that opens no thread of its own (a host's `needs you`, a model's trouble, or an empty allowance) counts as the card in view once dealt, until the user moves elsewhere, so the next `space-j` skips it the same way and deals the cards below it, and `space s` snoozes that card itself (for a model's trouble, the cause, not the thread it opened). When the card in view is the only one waiting, it stays, nothing is skipped, and the echo says `only waiting card: Flaky clock test`. When nothing waits in focus, `desk.Desk` opens and the echo reads `nothing waits` (or `nothing waits · lab away` when a host is away, or `nothing waits in :rho` when focused on a label)
- set dealer focus, from `window.Commands` (weighted aliases `focus`, `quiet`, `dnd`): scope the deal (`space-j`) and chime to `all` (default), a `chat.Label` (e.g. `:focus rho` or `:focus roboman` — ignores other remote threads, while due `🔒` local private threads and every `needs you` cause still pass through: an empty allowance, a model outage, a host speaking another rho version, or a host refusing this device), or `quiet <duration>` (e.g. `:quiet 45m` or `:quiet 1h30m` — holds everything until quiet ends, and quiet ends in silence by design: what arrived meanwhile waits in deal order for the next `space-j`, with no catch-up chime; bare `quiet` or `set dealer focus` opens the prompt, with a `label here` row first for the open thread's label, and a focus it cannot read reopens the prompt). While a focus or quiet holds, a verdict's echo says so, such as `done: Flaky clock test · quiet 45m`. Active focus always shows in the Top-Right Global Status Bar on every screen (`focus :rho`, `quiet 32m`). `clear dealer focus` (`focus off`, `unfocus`) returns to `all`.

The highest-priority card deals first: waiting cards rise steadily with age (`+0.5/h`) so backlog never starves, while live threads (threads the user wrote in within the last hour) and due snoozed threads (remote or `🔒` local) receive a strong priority boost — and sound a single gentle chime when they arrive, as `window.Status line` says, once per arrival (a skip running out does not chime again, and an empty allowance chimes once for its account, not once per thread it blocks) — so pressing `space-j` after a chime always hands the user what just chimed. A due snoozed thread (or reminder) is live for the hour after the user is at the window: if it came due while they were away (the window without the keyboard, the device idle, the laptop asleep, or no rho window running), that hour starts when they return, and it stays live as long as they are away. A window that opens chimes for live cards that arrived while no window ran, under the usual chime rules. A waiting thread whose `chat.Draft` holds something the user has not sent (any words but spaces, or an image) deals after live cards and ahead of every other waiting card, so an answer they started comes back before new asks. Every deal re-evaluates to pull the top card at that moment. Cached waiting cards from an `away` host stay in the waiting pile and in normal deal order (`done` and `skip` work locally on the device; replies queue), **except** they never chime. A work failure (`failed · cargo exited 101`) is a message in its thread; system-wide runtime causes never spawn N thread cards (unreachable models stay calm `stuck`, and an empty Claude allowance spawns one `needs you` card opening `usage.Chart`). A card is answered with a reply or a `Verdict`.
rejected:
- staged push/fetch approval cards (`space a` / `space x`) · 2026-11-30 · replaced by GUI-owned `allow main pushes` (`ship-it`) leases; unleased `main` push is simply refused so the agent asks in a normal `Message`
- a separate `notes.Note` card kind · 2026-11-30 · personal memory is a `🔒` local private `chat.Thread` using identical card and snooze rules
- an always-on `●` waiting lamp in the status bar and `24m`/`38m` cold-backlog chimes · 2026-11-28 · removing the lamp and chiming only for live `<1h` answers and due local reminders keeps `One place, in focus` true and guarantees `space-j` opens what chimed
- an in-memory 30m skip cooldown that kept skipped cards in the active waiting count · 2026-11-28 · persisted sealed time-limited `done` with dwell-aware backoff (`5m` quick glance; `20m → 40m → 60m → 120m` cap) acts as effortless micro-snooze without cluttering Desk or hiding new messages
- never skipping a thread with an unfinished `Draft` · 2026-12-01 · `space-j` on a half-written thread dealt the next card and then the half-written one again, back and forth; ranking the draft higher brings it back, and a skip holds it out like any other card
- strict oldest-first FIFO ordering · 2026-11-26 · priority + recency puts active work first while `+0.5/h` aging prevents starvation
- `asks` and `result` as two kinds of card · 2026-11-20 · both wait the same way; the message either pings or it does not
- duplicating `deal` at `space` then `n` · 2026-11-26 · `space-j` (`ctrl-j`) already deals from anywhere
- a separate pre-deal return point or excluding dealt cards from `Places` MRU · 2026-11-28 · pure MRU is simpler and predictable

## rule a result already gone before results waited stays gone
Until 2026-11-20 a result faded and left the deal three days after it was written, with no verdict asked. A result that had already left by then counts as read, so the rule change does not bring months of old results back as cards. Asks and stops never faded, so they stay as they were.

## concept Verdict
decided: 2026-12-01 · verdicts exclude each other: one active verdict per thread, shown quietly in the thread's title row marker slot; `space m` replaces an active snooze and `space u` restores it
purpose: let the user say once what a card means to them, so rho remembers their answer.
principle: the user replies if they have words; otherwise they say done, snooze, or mute. If they change their mind about a sealed verdict, they can take it back.
sees: silent `space` prefix chords (`space m` mute and `space s` → `:snooze thread ` on any open thread; `space d` done on a waiting or skipped thread; `space u` undo anywhere; `space s` on an active allowance card, where `until reset` is a time it reads on `usage.Chart`), every verdict listed with its shortcut in `window.Commands` (`:`), and an echo in the Top-Right Global Status Bar naming the verdict and card, such as `done: Flaky clock test`.
does:
- reply: send the user's words and settle the thread through its latest message in view, as in `chat.Answer a message`; the thread stays on screen, and the next card waits for `Card.deal`
- done `space` then `d` (or `done` in `window.Commands` — scoped to a waiting or skipped thread in view or its horizontal attachment/`:log`; elsewhere echoes `not waiting here`): the user has read through the latest message they had in view in the thread's message column and has nothing more to say; put the card away (only a newer message or edit deals a thread again), and if it was on screen, open the next card in the active dealer focus (or, during `quiet`, the desk). A message or edit that came while scrolled below a stuck draft, or while on an attached `Terminal`/`Desktop`/`:log`, is not read: it still waits and deals, and the echo says `done: <title> · a newer message still waits` (and `space d` from a pane slides to the message column rather than silently settling it)
- mute `space` then `m` (or `mute` in `window.Commands` — works on any open `chat.Thread`, even before a card arrives): truly silences everything from the thread until unmuted, replacing any snooze or skip that held it; put any active card away, and if it was on screen, open the next one in the active dealer focus
- unmute: reopen the thread in `window.Places` (or filter with `muted:`); its title row says `muted` and `window.Commands` offers `unmute`. Restore any message that still waits without leaving the thread.
- snooze `space` then `s` (prefilling `:snooze thread ` in `window.Commands` — works on **any** open `chat.Thread`, waiting or not, and on an active allowance card on `usage.Chart`): opens the upper-third `Commands` panel on the `snooze thread` row, which before anything is typed offers `1h` (`Flaky clock test · 1h is → today 22:06`) and reads the time typed after it (`1h`, `3h`, `evening`, `tomorrow`, `next week`, `until reset` on allowance cards, ending at the earliest reset any host reports, plus `now` / `clear` on a snoozed thread; snoozing an already snoozed thread moves its time), with a resolved preview on the row that follows every key (`snooze thread 3h → today 23:38 · Flaky clock test`; it reads `45m`, `2d`, `evening`, `mon 9am`, `tomorrow 9:00`, or `tomorrow · 09:00`, words that are no time yet say so, `say how long, such as 45m, 3h, 2d, evening, tomorrow or mon 9am`, and `clear` reads `→ no snooze`); hides a waiting thread or schedules a quiet thread (remote or `🔒` local) to deal at that time (showing `snoozed · 2h`, or `reminder · tomorrow 09:00` for a thread that did not wait, in the title row; unlike `skip`, an explicit snooze holds firmly until due). On an unsent `🔒` local thread, `space s` saves the non-empty `Draft` as the first entry once the user confirms the time (or echoes `nothing to remind` if empty)
- unsnooze (`unsnooze thread`, aliases `wake`, `clear reminder`, in `window.Commands`): wake a snoozed thread early without relying on `space u`
- undo `space` then `u` (or `undo` in `window.Commands`): take back the last sealed verdict (`done`, `skip`, `mute`, `snooze`) given on this device, even after a restart (the first `space u` after a restart takes back the last thing said before it), or the last deleted `🔒` entry, bring the card or entry back as it was, and jump to its thread; with nothing to take back, the echo line reads `nothing to undo`. Does not undo sent messages or push leases. Inside a draft, `shift-u` redoes the last edit.
todo:
- one row per snooze time (`1h`, `3h`, `evening`, `tomorrow`, `next week`, and `now` / `clear` on a snoozed thread) under `snooze thread ` before anything is typed · 2026-12-01 · the built prompt offers `1h` and reads a typed time; picking from rows is not built yet
rejected:
- `space a` / `space x` push approve/deny chords · 2026-11-30 · replaced by `allow main pushes` (`ship-it`) thread leases
- a nested snooze sub-menu with count-digit prefixes (`space s 3 h`) · 2026-11-27 · `space s` opening `:snooze thread ` in `Commands` gives live resolved timestamp previews and one unified command UI
- `space u` undoing a just-sent thread or reply · 2026-11-26 · the user tells the agent or runs `cancel agent request` rather than overloading verdict undo

A thread holds one verdict at a time: a new verdict replaces the one that held, and its title row shows the one that holds now, quietly in its marker slot (`muted`; `snoozed · 2h`, the time a snooze of a waiting thread has left; `reminder · tomorrow 09:00`, when a snooze of a thread that did not wait deals, as `today 15:30`, `Sat 09:00` or `Mon 7 Dec 09:00`; or `skipped · 14m`), and nothing once it is over. The last one said holds: `space m` on a snoozed thread mutes it and drops the snooze, and `space u` (`undid mute: Flaky clock test`) takes the mute back so the snooze holds again, as it was; `space s` on a muted thread replaces the mute with a reminder that deals when due, and `space u` brings the mute back.

Sealed verdicts (`done`, `skip`, `mute`, `snooze`) are kept on the user's own devices. Between devices that hold the user's twelve-word secret phrase, they pass through attached hosts, sealed, so no host and no agent can read them; see `hosts.Device` and `hosts.Pair this device`. A device without the phrase keeps its verdicts to itself, and its status line says so.

## flow Clear what waits
runs: 50 a day
day: Know what wants them, and where they were.
when: the user has a few minutes and wants to clear what asks for them
want: open each thing that needs them and either answer it or say what to do with it
so that: nothing waits on the user without their knowing
steps:
1. the user deals the next `Card` with `space-j` (or clicks a row on `desk.Desk`)
2. the user reads the message (or checks `usage.Chart` for an empty allowance) where the card opened
3. the user replies, `chat.Answer a message`
   - without a reply, they give `Verdict.done`, `Verdict.snooze` with a time, or `Verdict.mute` (or switch Claude account on an allowance card)
4. the user continues until nothing waits in focus and the `desk.Desk` is on screen
system: orders cards from messages that ping, work failures, due snoozed threads (remote or `🔒` local), and runtime `needs you` notices; respects active dealer focus and smart skips.
user: the reply or verdict, and the time for a snooze.
cases: a result from days ago that has not been read; a work failure reported as a message; an empty Claude allowance card; a snoozed thread or local reminder returns; a host is away (cached cards stay answerable).

## rule undo brings the card back in view
when the user takes back a verdict, a skip, or a deleted `🔒` entry with `space u`, then the echo names what was taken back, such as `undid done: Flaky clock test`, `undid snooze until 15:00: …` or `undid delete entry: pack the big bag`, the entry's first words (after a restart a snooze reads `undid snooze: …`), and the thread opens, so the user sees what came back. One `undo` takes back the last of these, whichever screen said it.

## rule a reply settles the card
when the user replies to a `chat.Thread` that waits, then the thread is settled through the latest message visible when they replied, and its `Card` goes away. The reply is a message in the thread, read by every agent in it; only a newer message or edit after that deals the thread again.

## rule opening is not reading
when the user opens a `chat.Thread` and leaves it without a `Verdict` or a reply, then its `Card` stays as it was.

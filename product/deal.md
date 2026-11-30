# deal

Instead of an inbox to scan, the deal hands you the single card that needs you most via `space-j`. You reply if you have words; otherwise you give a verdict (`done`, `snooze`, `mute`) or `space-j` to skip for a bit.

## What becomes a card

1. **Any `Thread` with a waiting agent `Message`** (ask, result, or work failure like `failed · cargo exited 101`).
2. **Any `🔒` local private thread whose snooze came due.**
3. **One per-account `needs you` card** when a Claude account's allowance hits 0% (opens `usage.Chart`), or a single card for a non-recoverable upstream model failure — never N per-thread stop cards (see [agents.md](agents.md)).

*(Pre-2026-11-20 results that faded after 3 days stay counted as read.)*

## Priority & live chime

- **Live tier (deals first, newest first, chimes once on arrival):**
  - Threads you wrote in within the last hour (`< 1h`)
  - Due `🔒` local private threads
  - An allowance `needs you` card blocking a live thread
- **Backlog tier:** Rises steadily with age (`+0.5/h`) so old asks never starve. Never chimes.
- **Guarantee:** Pressing `space-j` right after a chime always opens what chimed.
- **Chime stays silent** on `Desk`, during `quiet`, when the thread's latest message is already visible in its message column, and for cached cards from `away` hosts. Cached `away`-host cards remain dealable and answerable (`done`/`skip` work locally; replies queue).

## Smart Skip (`space-j` on a waiting card in view)

When a waiting card is open and its **`Draft` is empty**, pressing `space-j` deals the next card and seals a **persisted time-limited `done`** (`Fact::Skip`) through the last message seen in the message column:
- **Dwell-aware backoff:** glanced (`< 3 s` in view) → **`5m`**; read (`≥ 3 s` in view) → **`20m → 40m → 60m → 120m`** (capped at `2h`) across repeated skips of the same unchanged message.
- **Auto-breaks & resets ladder** immediately on any new message, real edit, or reply.
- **While skipped:** leaves Desk's waiting rows (counted quietly as `· M skipped` in Desk's title row), shows `skipped · 14m` if revisited, is findable via `skipped:` in `Places`, and is undoable via `space u`.
- **Protections:** Never skips a thread with a non-empty `Draft` (`space-j` just deals the next card and leaves your half-written thread waiting). If it's the only waiting card in focus, stays put and echoes `only waiting card: <title>`.
- **Opening is not reading:** Leaving a thread via `tab`, `q`, or `space f` never marks it done or skipped.

## Verdicts

Verdicts (`done`, `skip`, `mute`, `snooze`) are stored sealed on your devices and synced sealed across paired devices (see [hosts.md](hosts.md)).

- **Reply (`enter` / `ctrl-enter` in Draft):** Settles the card through the latest message visible in the message column and stays on the thread; next card waits for `space-j`.
- **`space d` (`done`):** Settles a waiting or skipped thread through the last message actually seen in the message column and deals the next card. Any unseen message (arrived below a stuck draft or while on an attached `Terminal`/`Desktop`/`:log`) stays waiting — pressing `space d` from a pane slides to the message column and echoes instead of silently settling it.
- **`space m` (`mute`):** Works on **any** open thread (waiting or not). Silences everything from the thread until `unmute` (`muted:` in `Places`, `muted` in title row); if it was on screen, deals the next card.
- **`space s` (`snooze`):** Works on **any** open thread (waiting or not) and on an active allowance card on `usage.Chart`. Prefills `:snooze thread ` in `Commands` with presets (`1h`, `3h`, `evening`, `tomorrow`, `next week`, `until reset` on allowance cards, `now`/`clear` when snoozed) and live timestamp previews (`45m`, `2d`, `mon 9am`). Holds **firmly** until due (never breaks early on replies; wake early via `unsnooze thread`). On an unsent `🔒` local thread, saves the non-empty Draft as entry 1 first (or echoes `nothing to remind`).
- **`space u` (`undo`):** Takes back the last sealed verdict or skip (`done`, `skip`, `mute`, `snooze`), echoes what returned, and **jumps to its thread**. Does not undo sent messages or push leases.

## Dealer focus (`:focus` / `:quiet`)

- `set dealer focus` (`focus <label>`, `quiet <duration>`, `dnd`): Scopes `space-j` and chimes to one `:label` (due `🔒` local threads still pass through) or silences everything for `<duration>`. Always shown in the Top-Right Global Status Bar (`focus :rho`, `quiet 32m`). `clear dealer focus` (`focus off`) returns to `all`.

## Decided & rejected

- **Decided (2026-11-30):** Live `<1h` + due local + blocking allowance priority & single chime; persisted sealed dwell-aware Smart Skip (`5m` / `20m→2h`) never skipping non-empty Drafts; firm Snooze; `space m`/`space s` on any open thread; `space u` jumps to undone card; seen-through message watermark.
- **Rejected:** Always-on `●` lamp and `24m`/`38m` cold-backlog chimes; in-memory 30m skip cooldown; 1h reply breakthrough on Snooze; staged push-approval cards (`space a`/`space x`); separate `Note` card kind; strict FIFO ordering; `ask`/`result`/`fyi` sub-kinds; `space n` duplicate deal chord; nested snooze menu (`space s 3 h`); `space u` undoing sent messages.

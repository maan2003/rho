# notes

Personal memory in rho is simply a **sealed local-only `chat.Thread` (`🔒`)** — no separate `Notes` list screen, no `Find or start`, no `Private reply`, and no second `deal.Card` kind. It stays on the user's devices, synced sealed through attached hosts so no remote host or remote agent can ever read or write it.

## journey Something to remember tomorrow
goal: the user jots down a private note or reminder and rho brings it back on time without any remote host or agent ever seeing it.
starts when: something comes to mind that the user wants to remember later or tomorrow.
steps:
1. the user runs `new local thread` (alias `new note`) in `window.Commands`, types their entry in the `chat.Draft`, and sends with `ctrl-enter`, `Write something down`
2. if they want rho to bring it back at a specific time, they press `space` then `s` (`:snooze thread `) and pick a time (`tomorrow · 09:00`, `3 days`, etc.)
3. when that time arrives, the local thread deals via `space-j` just like any other thread; the user reads it and marks `done` (`space d`), skips (`space-j`), or snoozes it again (`space s`), `deal.Clear what waits`
done when: the user acted on the reminder and no remote host or remote agent ever saw its text.
day: Keep their own memory.

## concept Local thread
status: built code still has separate `Notes` list, `Note` screen, `Find or start`, `Private reply` (`alt-r`), and `CardKind::Due`; migrating to sealed local-only `chat.Thread`s (`🔒`) and retiring the separate notes UI.
decided: 2026-11-30 · delete `Notes` list, `Note`, `Find or start`, `Private reply` (`alt-r`), and the 2nd card kind completely; personal memory is a sealed local-only `chat.Thread` (`🔒`), reusing `Thread`, `Places` (`local:` / `note:`), `space s` snooze, `space-j` deal, `space d` done, and Smart Skip with zero special cases
purpose: keep personal notes, lists, and reminders in the user's own sealed threads on their devices, hidden from remote hosts and ready for future local device agents.
principle: the user runs `new local thread` (or `new note`), writes `Bring signed copy to clinic`, and hits `space s` for `tomorrow · 09:00`; the thread carries a clear `🔒` local marker so it is never confused with a remote agent thread, syncs sealed across paired devices, and deals identically when due.
sees: a `chat.Thread` clearly marked `🔒` (`local`) in its title row and `window.Places` rows; its first line (or renamed title) is its subject; entries can be added in `chat.Draft` or edited in place.
does:
- new local thread, from `window.Commands` (alias `new note`): open a fresh unsent `🔒` local `chat.Thread` in Insert mode; disappears if left empty
- find in `window.Places`: searchable alongside all places by subject or full text, and filterable with `local:` or `note:`
- snooze `space` then `s` (`:snooze thread `): schedule when this local thread should deal via `deal.Card.deal` using the exact same snooze, done, skip, and undo rules as every other thread
todo:
- trusted local device agents (on-device local LLMs with zero cloud/host egress) that can join `🔒` local threads to help organize, search, and remind · 2026-11-30 · parked until local LLM agent runtime is designed
rejected:
- a dedicated `Notes` list screen with its own `Find or start` mini-finder · 2026-11-30 · duplicated `window.Places` for a 2/week flow and broke the uniform key grammar
- `Private reply` (`alt-r`) inline margin remarks on work messages · 2026-11-30 · unused by the owner
- a separate `Note` reminder `CardKind` beside `chat.Thread` · 2026-11-30 · created duplicate snooze/skip/chime edge cases; local threads reuse `deal.Card` identically

## flow Write something down
status: migrating from separate `Note` screen to sealed `🔒` local `chat.Thread`.
runs: 2 a week
day: Keep their own memory.
when: something comes to mind that the user must not forget
want: write it down at once in a private place no remote agent can read
so that: the user finds it again later in `window.Places` (or gets dealt when snoozed)
steps:
1. the user runs `new local thread` (alias `new note`) in `window.Commands`; an unsent `🔒` local thread opens in Insert
2. the user writes and presses `ctrl-enter` (and optionally `space` then `s` to snooze it to a reminder time)
3. the user leaves with `tab`, `q`, or `space` then `f`; the local thread is immediately searchable in `window.Places` (`local:` / `note:`)
system: seals the thread's entries and any snooze time on the user's devices and mirrors them sealed across paired devices through attached hosts; never exposes them to any remote host or remote agent.
user: the words, and optional snooze time.
cases: two paired devices syncing a local thread; snoozing to tomorrow morning; leaving an empty local thread so it disappears cleanly.

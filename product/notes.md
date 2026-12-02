# notes

Personal memory in rho is simply a **sealed local-only `chat.Thread` (`🔒`)** — no separate `Notes` list screen, no `Find or start`, no `Private reply`, and no second `deal.Card` kind. It stays on the user's devices, synced sealed through attached hosts so no remote host or remote agent can ever read or write it.

## journey Something to remember tomorrow
goal: the user jots down a private note or reminder and rho brings it back on time without any remote host or agent ever seeing it.
starts when: something comes to mind that the user wants to remember later or tomorrow.
steps:
1. the user runs `new local thread` (alias `new note`) in `window.Commands`, types their entry in the `chat.Draft`, and sends with `enter` (or `ctrl-enter`), `Write something down`
2. if they want rho to bring it back at a specific time, they press `escape`, then `space` then `s` (`:snooze thread `) and pick a time (`tomorrow · 09:00`, `3 days`, etc.) — if the draft was not sent yet, `space s` saves it as the first entry once the time is chosen
3. when that time arrives, the local thread deals via `space-j` just like any other thread; the user reads it and marks `done` (`space d`), skips (`space-j`), or snoozes it again (`space s`), `deal.Clear what waits`
done when: the user acted on the reminder and no remote host or remote agent ever saw its text.
day: Keep their own memory.

## concept Local thread
decided: 2026-12-02 · delete `Notes` list, `Note`, `Find or start`, `Private reply` (`alt-r`), and the 2nd card kind completely; personal memory is a sealed local-only `chat.Thread` (`🔒`), reusing `Thread`, `Places` (`local:` / `note:`), `space s` snooze, `space m` mute, `space-j` deal, `space d` done, and Smart Skip, with an explicit trust-zone boundary (never leaves local devices, no remote `:tokens` or host commands); `enter` on an entry makes it editable in place, as a `not sent` reply is, leaving the `Draft` alone (sent empty, it is deleted, undoable with `space u`; `escape` leaves it as it was), while `f` picks links as on every `Read` surface
purpose: keep personal notes, lists, and reminders in the user's own sealed threads on their devices, hidden from remote hosts and ready for future local device agents.
principle: the user runs `new local thread` (or `new note`), writes `Bring signed copy to clinic`, and hits `space s` for `tomorrow · 09:00`; the thread carries a clear `🔒` local marker so it is never confused with a remote agent thread, syncs sealed across paired devices, and deals identically when due.
sees: a `chat.Thread` clearly marked `🔒` in its title row, `window.Places` rows, and `desk.Desk` rows; its first line (or renamed title) is its subject, and verdict echoes name it as its title row does, with the `🔒` (`mute: 🔒 Clinic paperwork`, `undid mute: 🔒 Clinic paperwork`), never a stale or deleted first entry, while a deleted entry is named by its own first words; entries are added in `chat.Draft` and edited/deleted by pressing `enter` on an entry, which turns editable right where it stands; `f` picks the links in entries, as on any thread. A `🔒` thread keeps words only: a pasted image is refused with `a 🔒 thread keeps words, not images`.
does:
- new local thread, from `window.Commands` (alias `new note`): open a fresh unsent `🔒` local `chat.Thread` in Insert mode; disappears if left empty
- edit or delete entry (`enter` on focused entry): make that entry editable right where it stands, in `INS`, with the same in-place editor as a `not sent` reply (`chat.Answer a message`) and a quiet line under it, `enter saves it, escape leaves it`; the `chat.Draft` is never touched, so words half-written there stay as they are. `enter` (or `ctrl-enter`) saves it in place and returns to `NOR` on it, and saved empty it is deleted, echoing `deleted entry: pack the big bag` (`space u` brings it back word for word, echoing `undid delete entry: pack the big bag`; a `🔒` thread with no entries disappears; last-writer-wins per entry across paired devices); `escape` in `NOR`, or leaving the thread, leaves it as it was (`edit cancelled`). Sending a new entry from the `Draft` keeps the `Draft` in `INS` for the next one
- fork (`fork thread` on an entry): an entry has at most one tangent, so forking an entry that has one opens it; otherwise a fresh `🔒` tangent opens with an empty `chat.Draft` in `INS` (no quote of the entry), its subject its own first line, and its oldest entry shows what it is about once as a quiet `about · <excerpt>` line (`about · an entry not here` once that entry is deleted); a fork left blank leaves nothing. The entry shows a quiet `↳ <tangent subject> · N messages` line under it (`1 message` for one entry), which `f` picks to open the tangent
- find in `window.Places`: searchable alongside all places by subject or full text, and filterable with `local:` or `note:`
- snooze `space` then `s` (`:snooze thread `): schedule when this local thread should deal via `deal.Card.deal` using the exact same snooze, done, skip, and undo rules as every other thread (saving any unsent draft as the first entry once the user confirms the time, or echoing `nothing to remind` if empty); `unsnooze thread` clears the reminder
- mute `space` then `m`: silence the local thread like any other thread
todo:
- trusted local device agents (on-device local LLMs with zero cloud/host egress) that can join `🔒` local threads to help organize, search, and remind · 2026-11-30 · parked until local LLM agent runtime is designed
rejected:
- pulling an entry into the `chat.Draft` to edit it, with `cancel edit` and `send or clear the draft first` · 2026-12-02 · it refused while the `Draft` held other words and broke `enter` in / `escape` out; the entry edits in place, as a `not sent` reply does
- a dedicated `Notes` list screen with its own `Find or start` mini-finder · 2026-11-30 · duplicated `window.Places` for a 2/week flow and broke the uniform key grammar
- `Private reply` (`alt-r`) inline margin remarks on work messages · 2026-11-30 · unused by the owner
- a separate `Note` reminder `CardKind` beside `chat.Thread` · 2026-11-30 · created duplicate snooze/skip/chime edge cases; local threads reuse `deal.Card` identically

## rule a local thread never leaves the trust zone
when a `chat.Thread` is created as a `🔒` local thread, then its zone is fixed forever and can never be converted to a remote thread: `:tokens` never complete, route, or spawn agents in its `Draft` (plain tags are added only via `tag thread`, kept sealed); remote host commands (`open log`, `open terminal`, `allow main pushes`, etc.) echo `local thread`; `fork thread` inherits `🔒`; `space n` or `alt-n` pressed from inside a `🔒` thread opens a blank remote thread offering nothing of it in completion; and remote agent search never sees `🔒` threads.

## flow Write something down
runs: 2 a week
day: Keep their own memory.
when: something comes to mind that the user must not forget
want: write it down at once in a private place no remote agent can read
so that: the user finds it again later in `window.Places` (or gets dealt when snoozed)
steps:
1. the user runs `new local thread` (alias `new note`) in `window.Commands`; an unsent `🔒` local thread opens in Insert
2. the user writes and presses `enter` (or `ctrl-enter`, or `escape`, then `space` then `s` to snooze it to a reminder time, saving it once the time is chosen)
3. the user leaves with `tab`, `q`, or `space` then `f`; the local thread is immediately searchable in `window.Places` (`local:` / `note:`)
system: seals the thread's entries and any snooze time on the user's devices and mirrors them sealed across paired devices through attached hosts; never exposes them to any remote host or remote agent.
user: the words, and optional snooze time.
cases: two paired devices syncing a local thread; snoozing to tomorrow morning; leaving an empty local thread so it disappears cleanly.

# notes

Personal memory in rho is simply a **sealed local-only `Thread` (`🔒`)** — no separate `Notes` list, no `Note` screen, no `Find or start`, no `Private reply` (`alt-r`), and no second card kind.

## How local threads work

- **Start one:** run `new local thread` (alias `new note`) in `Commands`. Opens a fresh unsent `🔒` local thread in `INS` (disappears if left empty).
- **Identify:** clearly marked `🔒` in its title row, `Places` rows (`local:` / `note:` filter), and `Desk` rows. Its first line (or renamed title) is its subject.
- **Add, edit, or delete entries:** write in `Draft` and send with `enter` (`ctrl-enter`). To edit or delete an existing entry, focus it and press `enter` (or pick it with `f`) to pull it into `Draft` — sending replaces it in place, sending empty deletes it (a `🔒` thread with no entries disappears; last-writer-wins per entry across paired devices).
- **Reminders & dealing:** press `space s` (`:snooze thread `) to schedule a reminder — if the draft was not sent yet, `space s` saves it as entry 1 first (or echoes `nothing to remind` if empty). When due, it deals via `space-j` with the exact same priority, chime, `space d` done, Smart Skip, and `space u` undo rules as any other thread.
- **Sync:** entries and snoozes stay sealed under your 12-word phrase and mirror across paired devices through attached hosts so no remote host or remote agent can ever read them.

## Trust-zone law (never leaves local devices)

A `🔒` thread's zone is fixed at creation and can never be converted to a remote thread:
- `:tokens` never complete, route, or spawn agents in its `Draft` (plain tags are added only via `tag thread`, kept sealed).
- Remote host commands (`open log`, `open terminal`, `allow main pushes`, etc.) echo `local thread`.
- `fork thread` inherits `🔒`.
- `ctrl-alt-m` from inside a `🔒` thread opens a blank remote thread carrying nothing.
- Remote agent search never sees `🔒` threads.

## Decided & rejected

- **Decided (2026-11-30):** Fold all notes into sealed `🔒` local-only `Thread`s with explicit trust-zone lock-down and `enter`/`f` entry editing.
- **Rejected:** Dedicated `Notes` list screen + `Find or start` finder; `Private reply` (`alt-r`) margin remarks under work messages; separate `CardKind::Due` note card kind.

## Later (`todo`)

- **Trusted local device agents** (2026-11-30): On-device local LLMs (zero cloud/host egress) that can join `🔒` local threads to help organize, search, and remind.

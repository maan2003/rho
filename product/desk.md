# desk

The desk answers what waits in a calm, simple text list. It is a glance, not a place to work: `space-j` deals the next card, and `i` opens a fresh unsent thread.

## journey Switching threads of work
goal: the user picks up a different thread where they left off.
starts when: the user decides to work on a different thread now.
steps:
1. the user glances at what waits on the desk, `Glance at what waits`
2. the user opens the thread by label or subject in `window.Places`, `window.Go to something by name`
3. the user picks up the thread, with their draft still there, `chat.Answer a message`, `chat.Draft`
done when: the user knows what waits and can carry on where they left off, drafts and all.
day: Know what wants them, and where they were.

## concept Desk
decided: 2026-12-02 · keep the built simple view-only `92 ch` text list (NO cursor, NO row selection, NO ambient graphic widgets, NO draft stuck on Desk); top-left title row holds `desk · N wait` (plus quiet `· M skipped` when cards are skipped), or `desk · quiet 45m` with no rows while `quiet` holds; never a recent place in `window.Places`; row 1 is Card 1 with up to seven 1-line rows (`subject · optional failed/away tag · quiet :label · quiet right age`) + `and N more`; `i` opens a fresh unsent `chat.Thread`
purpose: give a calm, scannable glance of what wants the user, deal the top card on `space-j`, and jump straight into a fresh unsent thread on `i`.
principle: the user comes back after lunch, glances at three waiting rows in a crisp view-only text list starting on row 1, and hits `space-j` to deal the first (or `i` to start a new thread).
sees: in Desk's own top-left title row, `desk`, `N wait` (counted from local cache while hosts connect, and `reading…` until the cache has been read, or, while the cache holds no host's mail at all, until each attached host has answered once or is away — never flashing a false `0 wait`), and quiet `· M skipped` when cards are temporarily skipped (`away` hosts and a label focus stay in the Top-Right Global Status Bar and are never repeated inside the Desk body); while `quiet` holds, `desk · quiet 45m` and an empty sheet instead, since quiet holds the backlog back here too; in a `92 ch` centered table whose left edge the title row shares, starting at row 1 after the `14 px` top gap (no subheader), up to seven 1-line tabular `deal.Card` rows in deal order (including locally cached waiting cards from away hosts), each showing subject (`🔒` prefix if local), quiet context after it when the card has one (`from · <parent subject>` for a tangent, `from · lab, ci` for a model's trouble, at most 40% of the subject cell), optional exception tag (`failed` / `lost` / `needs you` in `failed`, `away` or `draft` in `quiet`), right-aligned `quiet` primary `:label` (if any), and right-aligned `quiet` age, then `and N more · …` quietly below for the rest. Pure view-only glance — no cursor and no row selection.
does:
- open `tab` (or `open desk` in `window.Commands`, or `desk` typed in `window.Places`): show the desk, as `window.Screen`. The desk never takes a slot among the recent places, so `space f` then `enter` flips between the last two places the user worked in, never back to the desk
- deal `space-j` (`ctrl-j`), or click a row: open the top card in active dealer focus (or the clicked row)
- prefix `space`: silent `window.Screen` prefix (`space f` places, `space u` undo — never card verdicts)
- start a thread `i`: open a fresh unsent `chat.Thread` in Insert mode, as `chat.Start a thread`
rejected:
- ambient graphic widgets (stacked bars, horizon strips, tide bands, glyph grids) replacing the text list · 2026-11-30 · visual lab showed graphic widgets felt worse than the calm simple text list already built
- holding a single-slot unsent new-thread draft directly on `Desk` · 2026-11-30 · conflicted with Desk's chime suppression, limited the user to one unsent idea, and cluttered 30/day glances; `i` opening a real unsent `chat.Thread` keeps 1-key capture while keeping Desk pure
- making Desk an interactive editor buffer with a cursor or row-selection highlight · 2026-11-27 · Desk is strictly a calm view-only glance
- a narrowed Desk screen per label or project · 2026-11-26 · Desk is one global glance; filtering belongs in `window.Places`, and scoping belongs in `deal.Card.set dealer focus`
- deleting `Desk` and staying on the previous screen across cold returns · 2026-11-28 · after ten minutes idle, landing on `Desk` ensures `space-j` always deals the next (or chimed) card instead of accidentally skipping the thread left open before stepping away
- immediate deal on bare `space` on `Desk` · 2026-11-26 · broke `space f` on `Desk`; `space-j` already deals in one gesture, keeping `space` a uniform prefix everywhere

## screen Desk
decided: 2026-12-02 · pure view-only `92 ch` simple text list starting on row 1 (`subject · optional failed/away tag · quiet :label · quiet age`, up to 7 rows + overflow); top-left title row holds `desk · N wait` (and quiet `· M skipped`), or `desk · quiet 45m` with no rows while `quiet` holds; Top-Right Global Status Bar holds `away` hosts and active focus
answers: what needs the user now?
shows:
- top-left title row: `desk`, the global waiting count (`N wait`, counted from local cache while hosts connect; `reading…` before the cache is read, and with an empty cache until each attached host has answered once or is away), and quiet `· M skipped` when cards are skipped; `desk · quiet 45m`, the time quiet has left, while it holds
- `deal.Card` view-only tabular sheet (`92 ch`, starting on row 1 after the `14 px` top gap): up to seven 1-line waiting rows in deal order, each with subject, quiet `from · …` context (a tangent's parent thread, a model trouble's hosts), optional exception tag (`failed` / `lost` / `needs you` in `failed`, `away` or `draft` in `quiet`; `draft` on a card that holds only the user's unsent words), right-aligned `quiet` primary `:label`, and right-aligned `quiet` age. The overflow sits quietly below (`and 2 more · :rho`).
states:
- empty: top-left title row reads `desk · 0 wait` once every attached host answers; calm empty sheet
- loading: the title row reads `desk · reading…` until the local cache has been read; with cached cards it then counts from them, and while the cache holds no host's mail at all (a first start on an empty device) it keeps `reading…` until each attached host has answered once or is `away` or needs the user (never flashing a false `0 wait` while hosts connect); once it holds any host's mail it counts from it, and a host the cache holds nothing of that is still connecting adds its cards when it answers, while `connecting` shows calmly in the Top-Right Global Status Bar
- partial: waiting rows include locally cached cards from `away` hosts (marked calmly with `away` tag on those rows and `<host> away` once in the Top-Right Global Status Bar)
- error: hosts that are `away` stay calm in the Top-Right Global Status Bar; a host in `needs you` state (a missed security key touch, enrollment, a refused login, or another rho version) shows in red in the Top-Right Global Status Bar and is a `needs you` row here like any card (`lab needs a touch of your security key`, `hosts.Host`)
- quiet: while dealer focus is `quiet`, the title row reads `desk · quiet 45m` and the sheet shows no waiting rows, so neither `tab` nor `space-j` puts the held backlog in front of the user; the rows come back when quiet ends
- full: the view-only tabular waiting rows and quiet overflow line (no cursor)
keys:
- `space-j` (`ctrl-j`): deal the first card in focus, `deal.Card.deal`
- click a row: open that card directly (overflow opens the first hidden card)
- `i`: open a fresh unsent `chat.Thread`, `chat.Start a thread`
- `space`: silent `window.Screen` prefix (`space f` places, `space u` undo)
- `tab`: `window.Screen` (return to the previous place)
- `:`: `window.Commands`
starts: `Glance at what waits`, `deal.Clear what waits`, `chat.Start a thread`, `window.Go to something by name`
captures: [the desk](design/laptop-desk.png).
rejected:
- ambient visual-mass graphics instead of text rows · 2026-11-30 · simple text list is cleaner and faster to glance at
- an unread mark on what changed since the last glance · 2026-11-20 · the Desk is a glance; the deal orders what matters
- a draft tail at the bottom · 2026-11-20 · `i` opens a fresh unsent thread directly
- `moving`, up to ten threads that are not waiting with the latest words · 2026-11-21 · what moves is one name away in `window.Places`, where `working:` lists active threads

## flow Glance at what waits
runs: 30 a day
day: Know what wants them, and where they were.
when: the user has a moment or comes back after a while
want: see what asks for them without opening a thread
so that: they can choose whether to answer, start a new thread, or carry on where they were
steps:
1. the user opens the `Desk` with `tab`, or lands on it on a cold return
2. the user reads what waits (and sees calmly if cards are skipped, a host is away or connecting, or dealer focus is active; during `quiet`, only `desk · quiet 45m`)
system: counts and ranks waiting cards (keeping locally cached cards from away hosts, hiding active skipped cards with a quiet count) without pretending `0 wait` while hosts are away or still connecting.
user: whether to deal (`space-j`), click a row, start a new thread (`i`), or return (`tab` / `space f`).
cases: nothing waits; more than seven cards; skipped cards held back; a cold return; one of two hosts is away; dealer focus is set to a label; `quiet 45m` holding a backlog back; a host that needs a touch of the security key.

## rule a cold return opens the desk
decided: 2026-11-28 · kept at 10m so returning after a chime lands on Desk where `space-j` always opens the chimed card instead of skipping the thread left on screen
when the user returns within ten minutes away, then their `window.Screen` is where they left it; after more than ten minutes away, the `Desk` is on screen. Away begins when the window loses the keyboard, the device goes idle, or the laptop sleeps; time asleep counts as time away, even when the lid closed seconds after the last key while the user was at the window, and the desk's ages are fresh the moment the laptop wakes.

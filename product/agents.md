# agents

Agents do the work behind a thread's messages inside a host workset. Live tools (`Terminal`, `Desktop`) attach at the thread level on a horizontal strip right beside the thread's messages; when curious about raw tool calls or subagent prompts, `:log` opens a minimal raw monospace log stream.

## bet An agent is labour, not a colleague
instead of: reaching an individually named agent from each thread.
serves: Keep the work moving.
because: the user cares about the work, not the worker. The thread speaks for the work, and every workset, log, tool, and prompt is named by `<thread subject>` (with primary `:label` when present, such as `rho · Flaky clock test`) rather than opaque agent codes; short codes appear only as a quiet suffix when more than one agent runs in the same workset.
costs: the user opens `:log` to see which agent or subagent ran a particular tool call.

## bet Trust by inspection and scoped leases
instead of: agents that report what they did with no way to check, or interrupting every git fetch/push with a modal wall.
serves: Keep the work moving.
because: the user can slide horizontally to a thread's live `Terminal` or `Desktop`, or open `:log` when curious; fetches and feature-branch pushes run freely, and protected `main`/`master` pushes use a GUI-owned time-bounded `allow main pushes` (`ship-it`) lease on the thread rather than staged push-approval cards.
costs: an unleased `main` push is refused until the user runs `allow main pushes` (`ship-it`).

## journey An agent in trouble gets back on track
goal: the user gets the work going again so the result comes.
starts when: an agent stops or fails on work (or a Claude account allowance runs empty).
steps:
1. the user opens the work failure message in its thread (or the single runtime `needs you` allowance card in `usage.Chart`), `deal.Clear what waits`
2. the user reads the reason, `chat.Answer a message`
   - if curious about raw tool calls or subagent prompts, the user runs `:log` (`open log`), `Inspect the raw log`
3. the user replies with what should happen next, `chat.Answer a message`; replying wakes an existing `stopped` or `failed` agent in its own workset and runtime (or retries a refused start using the thread's recorded workspace and runtime)
4. the user gets the result after the work carries on, `deal.Clear what waits`
done when: the user sees the thread's result.
day: Keep the work moving.

## journey Work beside an agent and check it by hand
goal: the user inspects or fixes something directly in a thread's attached terminal or desktop and feeds back into the thread.
starts when: the user wants to verify behavior with their own eyes or hands.
steps:
1. from the `chat.Thread`, the user scrolls horizontally right onto an attached `Terminal` or `Desktop` (or attaches one via `open terminal` / `open desktop` in `window.Commands`), `Work beside an agent`
2. the user works live in `Guest` `INS` (or freezes and annotates a `Desktop` frame and copies it), pressing `escape` to enter rho `NOR` (and `physical-escape` to forward literal `escape` to the guest)
3. the user scrolls horizontally left back to the `chat.Thread` messages (or gives `space d` / `space s` directly in `NOR`)
done when: the user has verified or fixed the issue and answered the thread.
day: Reach anything.

## concept Workset
decided: 2026-11-30 · keep `Workset` strictly internal/separate from `window.Places` (delete `:worksets` list screen and `Workset` clutter from `Places`; delete `Change` / `open diff` and `Shell` completely); workset tools (`Terminal`, `Desktop`) attach horizontally to their `chat.Thread`, and raw activity is reached via `:log`
purpose: hold the host-side workspace, agents, raw log, and live tools (`Terminal`, `Desktop`) behind a `chat.Thread` without becoming a separate place or dashboard in `window.Places`.
principle: one or more agents work on a flaky test inside a host workset; the user never hunts for a workset in `Places` — live `Terminal` and `Desktop` sessions sit horizontally beside the thread, and `:log` opens the workset's raw log stream when curious.
sees: never listed in `window.Places` and has no `:worksets` directory screen; its label (`<label> · <thread subject>` or `<thread subject>`) names its `:log` and attached tools.
has:
- many `Agent`
- one `Log`
- many `Terminal` (attached on the thread's horizontal strip)
- many `Desktop` (attached on the thread's horizontal strip)
- many `chat.Thread`, the one it started from first
does:
- open log (`open log` / `:log` from `window.Commands`): open the workset's raw monospace `Log` stream; its row says what running it would do, `no workset` in a thread where no agent works and `no thread` with no thread in view, and running it then echoes the same word
- open thread (`open thread` in `window.Commands`, alias `its thread`): open the thread the workset works for, such as from its `:log`; echoes `the work has no thread` when there is none
todo:
- workset lifecycle and cleanup (archiving finished clones/tools without a half-baked `finish work` command) · 2026-11-27 · design clean workset archival/cleanup later
rejected:
- a `:worksets` list screen in `window.Places` · 2026-11-30 · violated `non-goal: An agent dashboard`; work is reached through its thread
- `Change` (`open diff`) dedicated diff screen · 2026-11-30 · removed completely; not worth maintaining
- `Shell` line-at-a-time shell (`rho-shell-view`) · 2026-11-30 · removed completely; private key world not worth it
- an ad-hoc `finish work` command · 2026-11-27 · revisit under `todo:`

## concept Agent
purpose: do a piece of the user's work inside a `Workset` on a host.
principle: an agent works from the user's message about a flaky test; if it stalls or uses the wrong model, the user can stop, cancel, compact, or change its runtime from `window.Commands` anywhere.
sees: its work label (`<label> · <thread subject>` or `<thread subject>`, with its short code such as `eng-q9tz` as a quiet suffix only when >1 agent runs in the workset), runtime, and state (`working`, `waiting`, `failed`, `retrying`, `lost`, `stopped`, or `archived`). There is no user-facing `idle` agent state or idle notice. `lost` means the host lost the agent: the process it ran in ended without a word. Like a work failure, it posts a stop message in the thread that deals as a `deal.Card` (`lost · worker exited`).
does:
- rewind agent, from `window.Commands` anywhere: takes back the agent's last turn and waits for the user
- compact agent, from `window.Commands` anywhere: shortens what the agent holds in mind
- reset agent cache, from `window.Commands` anywhere: starts the agent's model cache afresh
- stop agent, from `window.Commands` anywhere (weighted alias `kill`; supports inline target override like `:stop agent clock`): ends its work and the work of every agent it started, and keeps the log; the thread says `stopped by you`, with no new message, and still says it after the host restarts, until an agent in the thread works again; a later reply wakes it in its own workset and runtime
- set agent runtime, from `window.Commands` anywhere (supports inline arg like `:model sol-medium`, or asks `runtime (current):` with the host's other models and efforts of its kind): switches the agent's runtime
- cancel agent request, from `window.Commands` anywhere (weighted aliases `kill` / `abort`): stops what it is asking its model now and any command it is running, and the thread shows a quiet `cancelled` marker in its title row and on its `window.Places` row (not matched by `stopped:`) until an agent in the thread works again; the agent keeps its workset and reads the user's next reply

Each of these acts on the agent of the screen in view. When the screen names no single agent (several work in the thread, or the user is on `desk.Desk`), the command asks `agent:` in a `window.Prompt`, listing each agent with what it is doing; `open log` and `open thread` ask `workset:` the same way, and `open terminal`, `new terminal`, and `open desktop` ask it among the worksets that have a thread to open beside, defaulting only to one that does (a workset on no thread, such as one whose agent only posted into a thread, is never offered). From a `🔒` local thread each echoes `local thread`, and with nothing to offer, `no agent` or `no workset`. While the agent's host is `away`, each of these echoes `the agent's host is away`; when the host is not attached at all, it echoes `the agent's host is not attached`.

When a host restarts while an agent is in the middle of a turn, and the agent's work does not carry on after it, the agent's thread gets a stop once the host is back, `failed · the host restarted during this turn`, the same as a start the restart cut short, so the thread asks the user instead of going quiet. A stop always lands in the agent's own thread, and a swarm agent that fails to load posts `failed · <why>` there.
todo:
- meta-agent / supervisor that detects silent or dead agents (e.g. ending a turn with flashes only and no `chat.Message`) · 2026-11-27 · intentionally deferred

## concept Runtime
purpose: choose the model an agent thinks with and how hard it thinks.
principle: an agent starts on the host's default runtime (`opus-high` unless overridden inline with `:model <runtime>`); to switch a running agent, the user types `:model sol-medium` in `window.Commands`.
sees: a name such as `sol-medium`, `opus-high`, or `fable-high`.

## concept Log
decided: 2026-11-30 · replace heavy `Transcript` UI with a minimal raw monospace `:log` view (1-line-per-event live tail + lightweight filter & `/` search, `enter` expands a raw payload line; opened via `:log` only — never `enter` on a message, no steering chrome, no `rewind agent to here`, not listed in `Places`)
purpose: give the user a fast, low-UI raw event log of a thread's workset for occasional live peeking or inspecting subagent prompts and tool calls.
principle: an agent has been working for a few minutes, or the user is curious what prompt a subagent received; they run `:log`, filter by `prompt` or the subagent name, scan the plain 1-line entries, and hit `enter` on one line to see its full raw payload.
sees: a plain monospace stream (`Read` surface, zero heavy boxes or chrome), one line per event (`14:03:22 · eng-q9tz · tool · exec run()`, the agent column left out while the workset has one agent), its text on the heading's left edge, with only the kind word of an error line (`error`, or `tool` for a failed call) in red, opening at the bottom with the newest line focused and in view, live-tailing there while at the end, plus a lightweight filter line (by subagent/agent, `prompt`, `tool`, `error`, or free text).
does:
- open log (`open log` / `:log` from `window.Commands` on a thread): open the workset's raw log stream
- filter: narrow visible lines by agent/subagent, kind (`prompt`, `tool`, `error`), or text; `/` searches visible lines
- expand `enter` (or `f` hint label) on a line: expand or collapse that line's full raw payload (such as a subagent's full prompt or a command's output); a payload taller than the window scrolls with `j`/`k`, `ctrl-d`/`ctrl-u`, and `gg`/`G` inside it, and events arriving meanwhile never move the view off what the user is reading
rejected:
- an unshortened heavy `Transcript` screen opened by `enter` on every message, with brief dumps and per-step `rewind agent to here` steering · 2026-11-30 · felt like too much UI for what the user actually uses it for (occasional live peek and curiosity about subagent prompts/tool calls)

## screen Log
decided: 2026-11-30 · raw monospace 1-line-per-event live tail + Prompt filter, item-level `Read` surface (`j`/`k` steps events, `enter` expands / `escape` collapses), opened via `:log` only
answers: what raw events, tool calls, or subagent prompts ran in this thread's workset?
shows:
- top-left title row: `<workset label> · log` and runtime/activity marker (plus `↑ new` when a newer message arrived in the thread)
- an active filter indicator (if filtered) and the raw monospace event stream (1 line per event, opening on the newest line at the bottom and live-tailing there, `enter` expands one raw line's payload)
states:
- empty: `no events yet`
- loading: `loading log…`
- partial: live events streaming in while the work runs
- error: `<host> away` or `workset not found`
- full: filterable raw monospace event lines
keys:
- `j`, `k`: step event lines; `ctrl-d`, `ctrl-u`, `gg`, `G`: scroll (`G` re-attaches live tail)
- `/`, `?`, `n`, `N`: search lines (echoes `search wrapped` on wrap); `s` (or `filter log` in `window.Commands`, with an inline argument such as `:filter prompt eng-q9tz`): open `window.Prompt` to filter by agent/subagent, `prompt`, `tool`, `error`, or text
- `]e`, `[e`: next or previous error line
- `enter` / `f`: expand a line's raw payload (`escape` collapses / steps back out)
- `space`: silent `window.Screen` prefix (`space f` places, `space u` undo, plus thread verdicts through the thread's last seen message)
- `q`: return to the thread's message column
- `space-j` (`ctrl-j`), `tab`, `:`: `window.Screen`
starts: `Inspect the raw log`

## concept Terminal
decided: 2026-12-01 · host/workset terminals attach at the thread level on the thread's horizontal strip (`alt-h`/`alt-l` and non-chaining sideways swipe, landing safely in `NOR`); no laptop-owned terminals; `space` verdicts stay active in `NOR`; a terminal whose program exits drops to `NOR` by itself, so the next key is rho's
purpose: let the user type in a full host terminal beside a thread's workset.
principle: an agent attaches a terminal to the thread (or the user runs `open terminal`); the user presses `alt-l` (or swipes right outside a column strip) to slide onto the terminal in `NOR` (safe from stray keys), presses `i` or clicks for live `Guest` `INS`, presses `escape` to return to `NOR` (or `alt-h` from any mode to peek back at the thread), and presses `physical-escape` to forward literal `escape` to the program inside.
sees: the terminal filling the window on the thread's horizontal strip, at the size of the window; at the top, `<workset label> · term <n>`, the program's title, and `↑ new` if a newer message arrived in the thread; `INS` while typing and `NOR` while escaped; `connecting to <thread subject>…` while it connects; `terminal exited (0)` or `terminal disconnected` along the bottom when it ends (once the program exits, the pane drops to `NOR` by itself, so `q`, `alt-h`, `space f`, and every other key act on the next press, and `i` or a click stays in `NOR` and echoes the bottom line, `terminal exited (0)`; `open terminal` opens a fresh one); `· · · 120 lines lost · · ·` where old lines were trimmed.
does:
- attach / open: agents can attach a running terminal to their `chat.Thread`'s horizontal strip, or the user can open/add one with `open terminal` / `new terminal` in `window.Commands` (never cluttering global `window.Places`)
- live input (`Guest` `INS`): keys go to the terminal, except `escape` (enters rho `NOR`), `physical-escape` (forwards literal `escape`), `alt-h` / `alt-l` (slides between thread panes), `ctrl-shift-v` (paste), `ctrl-shift-;` (`window.Commands`), `ctrl-alt-m` (new unsent thread), and `space-j` / `space-shift-j` (deal)
- normal (`NOR`): standard `window.Screen` keys (`space f` places, `space u` undo, thread verdict chords `space d` / `space m` / `space s`, `space-j`, `tab`, `:`), `alt-h` / `q` (return to thread column), plus scrollback (`j`, `k`, `ctrl-d`, `ctrl-u`, `gg`, `G`) and search (`/`, `?`, `n`, `N`); `i` or clicking returns to `INS`
rejected:
- bare laptop-owned local PTY terminals · 2026-11-30 · owner never needed them; terminals stay host/workset-side

Closing or panning away leaves the terminal running on the host, and panning back shows its scrollback as it was. A terminal that drops, or that slept with the laptop, connects again by itself, trying again with growing pauses; a key typed while it cannot take input is not sent, and the echo says `terminal disconnected: input dropped` or `terminal busy: input dropped`. Panning onto a terminal or restoring it at window start opens in `NOR`, and in `NOR` the screen keeps showing the program's output live as it arrives, its history included, while the selection stays on its line. The terminal runs as the thread's workset, so a `main` push the user runs in it by hand uses the thread's `allow main pushes` lease.

## concept Desktop
decided: 2026-11-30 · workset desktops attach at the thread level on the thread's horizontal strip (`alt-h`/`alt-l` and non-chaining sideways swipe, landing safely in `NOR`); `space` verdicts stay active in `NOR`
purpose: let the user see and use a graphical app that a thread's workset runs, such as a browser or the rho window itself.
principle: an agent runs the app it is testing and attaches its live desktop to the thread; the user presses `alt-l` to slide onto the desktop in `NOR`, clicks or presses `i` to drive it live, presses `escape` for `NOR` (or `alt-h` / `q` to return to the thread), or freezes a frame, circles a button, and copies the annotated image.
sees: the app live, scaled to fit the window, on the thread's horizontal strip; at the top, `<workset label> · desktop`, its name, and `↑ new` if a newer message arrived in the thread, with `INS` while live and `NOR` when escaped; while drawing, a line along the bottom with `DRAW`, `u undo`, `y copy`, and `esc stop drawing`.
does:
- attach / open: agents can attach a live desktop to their `chat.Thread`'s horizontal strip, or the user can open one with `open desktop` in `window.Commands` (never cluttering global `window.Places`)
- live input (`Guest` `INS`): keys (including `space`), composed text from the input method, clicks, and wheel go to the remote app, and `ctrl-shift-v` types the user's clipboard into it; `escape` enters rho `NOR`; `physical-escape` forwards literal `escape`; `alt-h` / `alt-l` slides between thread panes; `ctrl-shift-;` opens `window.Commands`; `space-j` / `space-shift-j` deal directly
- normal (`NOR`): standard `window.Screen` keys (including thread verdict chords `space d` / `space m` / `space s`), `alt-h` / `q` return to thread column; `i` or clicking returns to live input
- draw on desktop, from `window.Commands`: hold the picture still; dragging draws red lines (`u` undo, `y` copy; `escape` or `ctrl-g` leaves drawing for `NOR`, and `back to live` resumes live view)
todo:
- copying text out of the remote app onto the user's clipboard · 2026-12-01 · the remote app's selection lives only in the desktop compositor, which needs a change to what it sends the window

Only a host reached over the network shows a desktop. Panning onto a desktop or opening it from a restore starts in `NOR`. A desktop out of view drops its stream on this window and connects again when shown; another device watching it keeps its live picture. A desktop that drops, or that falls too far behind on the user's input, shows `desktop disconnected` and connects again by itself. When the window loses keyboard focus, held keys/buttons are released.

## flow Inspect the raw log
runs: 3 a day
day: Keep the work moving.
when: an agent has been working for a while or the user is curious about subagent prompts or tool calls
want: skim raw events quickly with a lightweight filter without heavy UI
so that: the user sees what is running or what prompt/tool was used and returns immediately
steps:
1. from a `chat.Thread`, the user runs `:log` (`open log`) in `window.Commands`
2. the user watches the live tail or filters via `s` / `:filter` (`window.Prompt`), stepping events with `j`/`k` and pressing `enter` (or `f`) to expand a line's raw payload (`escape` collapses)
3. the user returns to the thread's message column with `q`
system: streams raw workset events in a plain monospace log without cluttering `window.Places`.
user: optional filter words.

## flow Work beside an agent
runs: 3 a day
day: Reach anything.
when: the user wants to check or interact with a thread's `Terminal` or `Desktop` directly
want: slide straight onto the live tool without hunting through commands or `Places`
so that: the user sees what the agent sees, acts there, and slides right back to the thread
steps:
1. from a `chat.Thread`, the user presses `alt-l` (or swipes right outside a multi-column strip) to slide onto an attached `Terminal` or `Desktop` in `NOR` (or attaches one via `open terminal` / `open desktop` in `window.Commands`)
2. the user presses `i` or clicks to work live in `Guest` `INS`; `escape` enters rho `NOR` (where thread verdicts, `:`, `space f`, `tab`, and `q` all work), `alt-h` slides right back to the thread from any mode, `physical-escape` sends literal `escape` to the guest, and `space-j` deals directly
system: keeps attached terminals and desktops running on the host across pans and thread revisits, scoped cleanly to the thread without polluting global `window.Places`.
user: what to type or click.

## rule attached tools on a thread take its verdicts
decided: 2026-11-30 · verdicts from attached panes/`:log` respect the thread's seen-through message watermark
when the user is on a `chat.Thread`'s horizontal `Terminal` or `Desktop` (or its `:log`) in `NOR`, then `space m` and `space s` act on that thread, and `space d` settles only through the newest message the user actually saw in the thread's message column; if a newer unseen message arrived meanwhile, `↑ new` appears on the pane and `space d` slides to the message column and echoes that a newer message awaits instead of silently settling it.

## rule a new thread starts the work automatically
when the user sends an opening `chat.Message` via `chat.Start a thread`, then any standing swarm `chat.Label` (`:roboman`, …) joins and subscribes to the thread; if no swarm label is named, rho starts a fresh agent in its own workset (cloning any `:repo` or repo-bound `:label`, working directly in the live host directory of any `:dir` or directory-bound `:label`, or starting in a scratch directory, on any `:model` override or the host default). A thread started with `ctrl-alt-m` carries its origin's workspace label, a repository's or a directory's, so a directory label stacks several agents on the same live folder on purpose, while a repository label gives each a clone of its own.

## flow Allow main pushes
decided: 2026-12-01 · delete the staged-push UI, `space a`/`space x`, push approval cards, and fetch approvals completely; fetches and feature-branch pushes run freely; protected-ref mutations (`main`/`master` pushes, tags, PR merges) use a GUI-owned `allow main pushes [duration]` lease (weighted alias `ship-it`, default `30m`, e.g. `2d`, strictly via `window.Commands` — never inline in message text); multi-thread worksets are allowed, and the grant clearly names/selects the workset/agent id + repo (warning when shared across threads), granting directly only from the refused thread when its workset serves that thread alone (`main push refused · 3m` in title row); agents try protected mutations first, and an unleased one is refused by host/octo so the agent asks in a normal `Message`; a grant posts a short note in the thread that wakes the waiting agent; the thread's attached `Terminal` pushes under the same lease
runs: 3 a day
day: Keep the work moving.
when: the user is ready for a workset's work to merge and push to `main` or `master` (or tag / merge a PR)
want: grant time-bounded permission in one command — without approving every fetch or reading a raw 64 KB git dump
so that: no agent mutates `main` without the user's explicit word, and shipping feels effortless
steps:
1. when an agent's work is ready to land, it simply tries the push to `main`/`master` (or the tag or PR merge); without a lease the host refuses it, and git's own output says `main push needs allow main pushes: ask the user in your thread to run allow main pushes for <repo>`; the title row reads `main push refused · 3m`, and the agent asks the user to run `ship-it` in a normal `chat.Message`
2. the user runs `allow main pushes` (weighted alias `ship-it`, default `30m`, or inline duration such as `:ship-it 2h` / `:ship-it 2d`) in `window.Commands` (strictly `:` Commands — never inline in draft prose)
   - run from the thread whose push was refused, when that thread's workset serves no other thread, it grants directly and echoes `allowed main pushes on <owner/repo> for <label · subject> · 30m`
   - otherwise a `window.Prompt` lists rows `<owner/repo> for <label · subject> / <agent codes>` (noting a workset shared by several threads) and the user picks one; a repo refused on another thread is never granted without this prompt
3. the grant posts the user's message `ship-it: main pushes allowed on <owner/repo> for 30m` in the thread where the user ran it, which settles that thread's waiting ask, wakes the waiting agent at once and keeps a visible record; the title row quietly notes `ship-it · 28m` while active (filterable via `ship-it:` in `window.Places`); the agent lands cleanly on its own (and the user can run `revoke main pushes` anytime to end the lease early: `revoked main pushes on …`, or `no lease held on …`)
system: fetches, feature-branch pushes, and opening pull requests run freely through the host's GitHub credentials (`octo`); protected-ref mutations (`main`/`master` pushes, tags, and PR merges via `octo`) are refused unless an active GUI-signed lease covers that `(workset, repo)`, its end set by the host from the granted duration on the host's own clock,, on a host reached over the network and on a host on this machine alike. A window on the same machine as its host grants only once it is paired with that host (`allow main pushes: pair this window with this host first: run rho on the host's machine and open the rho:// link it prints`). The repositories a host has seen and their refusals survive a host restart; a refusal lapses after 24 hours. A push the user runs by hand in the thread's attached `Terminal` uses the same lease. Multi-thread shared worksets are allowed once selected/confirmed. Neither an agent nor a `chat.Mock` nor quoted draft text can ever invoke or spoof a lease, and a lease never covers anything done outside `octo`.
user: the command in `window.Commands`, optional duration, and target confirmation when multiple repos/worksets or shared worksets apply.
cases: refused thread with its own workset (`ship-it` grants directly for 30m); multi-workset or shared-workset thread (prompt names repo, thread, and agent codes); a repo refused on another thread (always prompts); a refusal older than 24 hours; long lease (`:ship-it 2d`); revoking early; unleased agent hits refusal and asks cleanly in the thread; a waiting agent waking on the grant's note; a grant on a workset no agent of which reads the thread now (`no agent of that workset reads #12 now`), or whose note did not land (`main pushes on <repo> are allowed, but #12 did not hear it`); a manual push from the attached terminal; a host on this machine, before and after pairing with it.
rejected:
- inline `:ship-it` inside `chat.Draft` message text · 2026-11-30 · quoting or pasting agent text could spoof a lease; `:` Commands is 1 second away and 100% GUI-owned
- staged per-push/per-fetch approval cards dumped below the thread `Draft` (`space a` / `space x`, 64 KB diff wall) · 2026-11-30 · noisy, buried the agent's message, interrupted routine fetches, and created an island spoofing surface; replaced by GUI-owned `allow main pushes` (`ship-it`) leases
- a synchronous 60-second pop-over prompt over whatever screen is active · 2026-11-26 · stole keypresses and timed out while away

## rule a main push needs a lease
when an `Agent` (or the user by hand in the thread's attached `Terminal`) pushes to `main` or `master`, pushes a tag, or merges a PR, then the host allows it only while an active GUI-granted `allow main pushes` (`ship-it`) lease covers that workset and repository; otherwise the host refuses immediately, records the refusal (`main push refused · 3m` in the thread title row), and the agent asks the user in a normal `chat.Message`. The agent tries first and asks only after a refusal. Fetches, feature-branch pushes, and opening pull requests run freely without a lease.

## rule a refused start leaves a message
when a start cannot use the requested repository, directory, model, or host before it creates an `Agent`, then the `chat.Thread` (including a locally queued offline start) keeps a `failed` stop that names the place and the host and ends `reply with a corrected :repo, :dir or :model to retry here` (the corrected tokens override the failed ones; the retry stays on the same host). A start that a host restart cut short fails the same way, with `the host restarted before the thread started`. A later start shows its own progress without erasing the stop from history.
rejected:
- a separate `write thread again` command duplicating reply-to-retry · 2026-11-30 · replying on the placeholder thread with corrected tokens is one unified path
- telling the user to run `start agent here` · 2026-11-21 · no command has that name

## rule system-cause stops stay out of thread messages
decided: 2026-11-30 · transient unreachable model = calm auto-retrying `stuck` status (`<host> · <provider> stuck · N`, self-clearing, `stuck:` filter), escalating to ONE card per cause only for non-recoverable failures (revoked key, bad `:model`, or prolonged outage); empty Claude allowance = single per-account `needs you` card opening `usage.Chart` (snoozable until reset, clears on switch OR reset); work failures stay thread messages
when an `Agent` hits a transient unreachable model, then it keeps retrying automatically and its thread shows a calm `stuck` marker in the title row and `window.Places` (even while another agent in the same thread works: `allowance empty` outranks `stuck`, which outranks `working`) (`stuck:` filter, plus `<host> · <provider> stuck · N` in the Top-Right Global Status Bar) that clears itself on recovery without posting stop messages or cards; only a non-recoverable upstream failure (such as a revoked key, retired/invalid model, or prolonged outage past threshold) escalates to **one** `needs you` card per cause (never N), which opens the most recently written thread that cause holds, or echoes `<title>: no thread waits on it now` when none does. When a Claude account's allowance runs empty, each thread it holds up reads `allowance empty` in its title row and on its `window.Places` row, and rho surfaces **one** per-account `needs you` card across attached hosts (`claude/work allowance empty · 14 threads wait`) that opens `usage.Chart`, chimes if blocking a live thread, takes `space s` (with `until reset` as its time) and `space-j` skip, and clears automatically once the active account has room (by switching accounts or after reset). Actual work failures (`failed · cargo exited 101`) remain thread messages.
rejected:
- posting a stop message on every thread after three minutes stuck or when an account allowance empties · 2026-11-30 · exploded into N identical stop cards for a single upstream cause that one action fixes

## rule rewinding takes back its messages
when `rewind agent` takes back a turn that wrote a message, then the withdrawn message is still readable as `taken back` but no longer deals. A message since changed by another turn is not withdrawn.

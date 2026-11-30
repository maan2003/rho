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
- open log (`open log` / `:log` from `window.Commands`): open the workset's raw monospace `Log` stream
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
sees: its work label (`<label> · <thread subject>` or `<thread subject>`, with its short code such as `eng-q9tz` as a quiet suffix only when >1 agent runs in the workset), runtime, and state (`working`, `waiting`, `failed`, `retrying`, `stopped`, or `archived`). There is no user-facing `idle` agent state or idle notice.
does:
- rewind agent, from `window.Commands` anywhere: takes back the agent's last turn and waits for the user
- compact agent, from `window.Commands` anywhere: shortens what the agent holds in mind
- reset agent cache, from `window.Commands` anywhere: starts the agent's model cache afresh
- stop agent, from `window.Commands` anywhere (weighted alias `kill`; supports inline target override like `:stop agent clock`): ends its work and keeps the log; the thread says `stopped by you`, with no new message; a later reply wakes it in its own workset and runtime
- set agent runtime, from `window.Commands` anywhere (supports inline arg like `:model sol-medium`, or asks `runtime (current):` with the host's other models and efforts of its kind): switches the agent's runtime
- cancel agent request, from `window.Commands` anywhere (weighted aliases `kill` / `abort`): stops what it is asking its model now

While the agent's host is `away`, each of these echoes `the agent's host is away`; when the host is not attached at all, it echoes `the agent's host is not attached`.
todo:
- meta-agent / supervisor that detects silent or dead agents (e.g. ending a turn with flashes only and no `chat.Message`) · 2026-11-27 · intentionally deferred

## concept Runtime
purpose: choose the model an agent thinks with and how hard it thinks.
principle: an agent starts on the host's default runtime (`opus-high` unless overridden inline with `:model <runtime>`); to switch a running agent, the user types `:model sol-medium` in `window.Commands`.
sees: a name such as `sol-medium`, `opus-high`, or `fable-high`.

## concept Log
status: built code currently renders a heavy unshortened `Transcript` screen opened via `enter` on messages + `:worksets`; replacing with a minimal raw monospace `:log` stream with lightweight filters and removing `enter`-on-message and `:worksets`.
decided: 2026-11-30 · replace heavy `Transcript` UI with a minimal raw monospace `:log` view (1-line-per-event live tail + lightweight filter & `/` search, `enter` expands a raw payload line; opened via `:log` only — never `enter` on a message, no steering chrome, no `rewind agent to here`, not listed in `Places`)
purpose: give the user a fast, low-UI raw event log of a thread's workset for occasional live peeking or inspecting subagent prompts and tool calls.
principle: an agent has been working for a few minutes, or the user is curious what prompt a subagent received; they run `:log`, filter by `prompt` or the subagent name, scan the plain 1-line entries, and hit `enter` on one line to see its full raw payload.
sees: a plain monospace stream (`Read` surface, zero heavy boxes or chrome), one line per event (`time · agent · kind · summary`), live-tailing at the bottom when already at the end, plus a lightweight filter line (by subagent/agent, `prompt`, `tool`, `error`, or free text).
does:
- open log (`open log` / `:log` from `window.Commands` on a thread): open the workset's raw log stream
- filter: narrow visible lines by agent/subagent, kind (`prompt`, `tool`, `error`), or text; `/` searches visible lines
- expand `enter` (or `f` hint label) on a line: expand or collapse that line's full raw payload (such as a subagent's full prompt or a command's output)
rejected:
- an unshortened heavy `Transcript` screen opened by `enter` on every message, with brief dumps and per-step `rewind agent to here` steering · 2026-11-30 · felt like too much UI for what the user actually uses it for (occasional live peek and curiosity about subagent prompts/tool calls)

## screen Log
status: migrating from heavy `Transcript` screen to minimal raw monospace `:log` stream.
decided: 2026-11-30 · raw monospace 1-line-per-event live tail + lightweight filter, `Read` surface, opened via `:log` only
answers: what raw events, tool calls, or subagent prompts ran in this thread's workset?
shows:
- top-left title row: `<workset label> · log` and runtime/activity marker
- a minimal filter line and the raw monospace event stream (1 line per event, live-tailing at bottom, `enter` expands one raw line's payload)
states:
- empty: `no events yet`
- loading: `loading log…`
- partial: live events streaming in while the work runs
- error: `<host> away` or `workset not found`
- full: filterable raw monospace event lines
keys:
- `j`, `k`, `ctrl-d`, `ctrl-u`, `gg`, `G`: scroll (`G` re-attaches live tail)
- `/`, `n`, `N`: search lines; filter input narrows by agent/kind/text
- `]e`, `[e`: next or previous error line
- `f` / `enter`: expand or collapse a line's raw payload
- `space`: silent `window.Screen` prefix (`space f` places, `space u` undo, plus thread verdict chords when waiting)
- `space-j` (`ctrl-j`), `tab`, `q`, `:`: `window.Screen`
starts: `Inspect the raw log`

## concept Terminal
status: built terminals currently open as separate `Places` entries via `open terminal`; evolving so workset terminals attach horizontally to their `chat.Thread` (no laptop-owned terminals).
decided: 2026-11-30 · host/workset terminals attach at the thread level on the thread's horizontal strip (scroll right from the thread to reach, left to return); no laptop-owned terminals; `space` verdicts stay active in `NOR`
purpose: let the user type in a full host terminal beside a thread's workset.
principle: an agent attaches a terminal to the thread (or the user runs `open terminal`); the user scrolls horizontally right from the thread straight into the live terminal (`Guest` `INS`), types commands, presses `escape` to enter rho `NOR` (for scrollback, thread verdicts, or scrolling left back to the thread), and presses `physical-escape` to forward literal `escape` to the program inside.
sees: the terminal filling the window on the thread's horizontal strip; at the top, `<workset label> · term <n>` and the program's title; `INS` while typing and `NOR` while escaped; `terminal exited (0)` or `terminal disconnected` along the bottom when it ends; `· · · 120 lines lost · · ·` where old lines were trimmed.
does:
- attach / open: agents can attach a running terminal to their `chat.Thread`'s horizontal strip, or the user can open/add one with `open terminal` / `new terminal` in `window.Commands` (never cluttering global `window.Places`)
- live input (`Guest` `INS`): keys go to the terminal, except `escape` (enters rho `NOR`), `physical-escape` (forwards literal `escape`), `ctrl-shift-v` (paste), `ctrl-shift-;` (`window.Commands`), `ctrl-alt-m` (new unsent thread), and `space-j` / `space-shift-j` (deal)
- normal (`NOR`): standard `window.Screen` keys (`space f` places, `space u` undo, thread verdict chords `space d` / `space m` / `space s`, `space-j`, `tab`, `q`, `:`), horizontal scroll left back to the thread, plus scrollback (`j`, `k`, `ctrl-d`, `ctrl-u`, `gg`, `G`) and search (`/`, `n`, `N`); `i` or clicking returns to `INS`
rejected:
- bare laptop-owned local PTY terminals · 2026-11-30 · owner never needed them; terminals stay host/workset-side

Closing or panning away leaves the terminal running on the host. A terminal restored at window start opens in `NOR`.

## concept Desktop
status: built desktops currently open as separate `Places` entries via `open desktop`; evolving so workset desktops attach horizontally to their `chat.Thread`.
decided: 2026-11-30 · workset desktops attach at the thread level on the thread's horizontal strip (scroll right from the thread to reach, left to return); `space` verdicts stay active in `NOR`
purpose: let the user see and use a graphical app that a thread's workset runs, such as a browser or the rho window itself.
principle: an agent runs the app it is testing and attaches its live desktop to the thread; the user scrolls horizontally right straight onto the live desktop, presses `escape` for rho `NOR` (to pan left back to the thread, deal, or give a thread verdict), or freezes a frame, circles a button, and copies the annotated image.
sees: the app live, scaled to fit the window, on the thread's horizontal strip; at the top, `<workset label> · desktop` and its name, with `INS` while live and `NOR` when escaped; while drawing, a line along the bottom with `DRAW`, `u undo`, `y copy`, and `esc live`.
does:
- attach / open: agents can attach a live desktop to their `chat.Thread`'s horizontal strip, or the user can open one with `open desktop` in `window.Commands` (never cluttering global `window.Places`)
- live input (`Guest` `INS`): keys (including `space`), clicks, and wheel go to the remote app; `escape` enters rho `NOR`; `physical-escape` forwards literal `escape`; `ctrl-shift-;` opens `window.Commands`; `space-j` / `space-shift-j` deal directly
- normal (`NOR`): standard `window.Screen` keys (including thread verdict chords `space d` / `space m` / `space s`), horizontal scroll left back to the thread; `i` or clicking returns to live input
- draw on desktop, from `window.Commands`: hold the picture still; dragging draws red lines (`u` undo, `y` copy, `escape` / `ctrl-g` / `back to live` resumes live view)

Only a host reached over the network shows a desktop. Opening a desktop from a restore starts in `NOR`. When the window loses keyboard focus, held keys/buttons are released.

## flow Inspect the raw log
status: migrating from `Look into the work` (`Transcript` via `enter` on message) to `:log` raw monospace stream.
runs: 3 a day
day: Keep the work moving.
when: an agent has been working for a while or the user is curious about subagent prompts or tool calls
want: skim raw events quickly with a lightweight filter without heavy UI
so that: the user sees what is running or what prompt/tool was used and returns immediately
steps:
1. from a `chat.Thread`, the user runs `:log` (`open log`) in `window.Commands`
2. the user watches the live tail or filters by subagent/agent, `prompt`, `tool`, `error`, or text (pressing `enter`/`f` on a line to expand its raw payload)
3. the user returns to the thread with `q` or `space f` + `enter`
system: streams raw workset events in a plain monospace log without cluttering `window.Places`.
user: optional filter words.

## flow Work beside an agent
runs: 3 a day
day: Reach anything.
when: the user wants to check or interact with a thread's `Terminal` or `Desktop` directly
want: slide straight onto the live tool without hunting through commands or `Places`
so that: the user sees what the agent sees, acts there, and slides right back to the thread
steps:
1. from a `chat.Thread`, the user scrolls horizontally right onto an attached `Terminal` or `Desktop` (or attaches one via `open terminal` / `open desktop` in `window.Commands`)
2. the user works live in `Guest` `INS`; `escape` enters rho `NOR` (where thread verdicts, `:`, `space f`, `tab`, and horizontal scroll left back to the thread all work identically), `physical-escape` sends literal `escape` to the guest, and `space-j` deals directly
system: keeps attached terminals and desktops running on the host across pans and thread revisits, scoped cleanly to the thread without polluting global `window.Places`.
user: what to type or click.

## rule attached tools on a thread take its verdicts
decided: 2026-11-30 · resolves previous `agents.md:238` seam cleanly by construction
when the user is on a `chat.Thread`'s horizontal `Terminal` or `Desktop` (or its `:log`) in `NOR` and that thread waits, then `space d`, `space m`, and `space s` act on that thread's card.

## rule a new thread starts the work automatically
when the user sends an opening `chat.Message` via `chat.Start a thread`, then any standing swarm `chat.Label` (`:roboman`, …) joins and subscribes to the thread; if no swarm label is named, rho starts a fresh isolated agent in its own workset (cloning any `:repo` or repo-bound `:label`, using any `:dir`, or starting in a scratch directory, on any `:model` override or the host default).

## flow Allow main pushes
status: built code currently stages individual push/fetch approvals (`asks.rs`, `space a`/`space x`); migrating to GUI-owned `allow main pushes` (`ship-it`) thread leases and free fetches.
decided: 2026-11-30 · delete staged-push UI (`asks.rs`), `space a`/`space x`, `CardKind::Approve`, and fetch approvals completely; fetches and feature-branch pushes run freely; protected `main`/`master` pushes use a GUI-owned `allow main pushes [duration]` lease (weighted alias `ship-it`, default `30m`, e.g. `2d`, via `Commands` or inline on send) scoped to `(thread/workset, repo)` (direct when 1 repo/workset or repo-bound label, prompts when >1 or ambiguous, shown calmly in title row, revocable); unleased `main` push is simply refused by host/octo so the agent asks in a normal `Message`
runs: 3 a day
day: Keep the work moving.
when: the user is ready for a thread's work to merge and push to `main` or `master`
want: grant that thread time-bounded permission to push `main` in one command or reply — without approving every fetch or reading a raw 64 KB git dump
so that: no agent pushes `main` without the user's explicit word, and shipping feels effortless
steps:
1. when an agent is ready to land on `main`/`master` (or hits the host's refusal `main push needs allow main pushes`), it asks in a normal `chat.Message`
2. the user runs `allow main pushes` (weighted alias `ship-it`, default `30m`, or inline duration such as `:ship-it 2h` / `:ship-it 2d`) in `window.Commands` — or includes `:allow-main-pushes` / `:ship-it` directly in their reply (intercepted strictly by the GUI on send)
   - if the thread has one repo/workset (or one unambiguous repo-bound `:label`), the lease grants directly and echoes `allowed main pushes on rho · 30m`
   - if the thread spans more than one repo/workset (or is ambiguous), a `window.Prompt` asks which repo (or `all in this thread`) before granting
3. the title row quietly notes `ship-it · 28m` while active; the agent pushes cleanly on its own (and the user can run `revoke main pushes` anytime to end the lease early)
system: fetches and non-`main`/non-`master` branch pushes run freely through scoped host credentials (`octo`); `main`/`master` pushes are refused unless an active GUI-signed lease covers that `(thread/workset, repo)`. Neither an agent nor a `chat.Mock` can ever invoke or spoof a lease.
user: the command (or inline token) and optional duration.
cases: 1-repo thread (`ship-it` grants directly for 30m); multi-workset thread (prompts to pick repo); long lease (`:ship-it 2d`); revoking early; unleased agent hits refusal and asks cleanly in the thread.
rejected:
- staged per-push/per-fetch approval cards dumped below the thread `Draft` (`space a` / `space x`, 64 KB diff wall) · 2026-11-30 · noisy, buried the agent's message, interrupted routine fetches, and created an island spoofing surface; replaced by GUI-owned `allow main pushes` (`ship-it`) leases
- a synchronous 60-second pop-over prompt over whatever screen is active · 2026-11-26 · stole keypresses and timed out while away

## rule a main push needs a lease
when an `Agent` pushes to `main` or `master`, then the host allows it only while an active GUI-granted `allow main pushes` (`ship-it`) lease covers that thread/workset and repository; otherwise the host refuses the push immediately so the agent asks the user in a normal `chat.Message`. Fetches and feature-branch pushes run freely without a lease.

## rule a refused start leaves a message
when a start cannot use the requested repository, directory, or host before it creates an `Agent`, then the `chat.Thread` keeps a `failed` stop that names the place and the host and tells the user they can reply to retry (with corrected `:repo` / `:dir` / `:host` tokens if needed). A later start shows its own progress without erasing the stop from history.
rejected:
- telling the user to run `start agent here` · 2026-11-21 · no command has that name

## rule system-cause stops stay out of thread messages
decided: 2026-11-30 · unreachable model = calm `stuck` status (no stop card storm); empty Claude allowance = single `needs you` card opening `usage.Chart`; work failures stay thread messages
when an `Agent` cannot reach its model, then its thread shows a calm `stuck` marker in the title row and `window.Places` (and a quiet notice in the Top-Right Global Status Bar) without posting a stop message or dealing a card. When a Claude account's allowance runs empty, the host surfaces **one** `needs you` card naming the cause (`claude/work allowance empty · 14 threads wait`) that opens `usage.Chart` and clears when the user switches accounts. Actual work failures (`failed · cargo exited 101`) remain thread messages.
rejected:
- posting a stop message on every thread after three minutes stuck or when an account allowance empties · 2026-11-30 · exploded into N identical stop cards for a single upstream cause that one action fixes

## rule rewinding takes back its messages
when `rewind agent` takes back a turn that wrote a message, then the withdrawn message is still readable as `taken back` but no longer deals. A message since changed by another turn is not withdrawn.

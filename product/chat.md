# chat

Each piece of work — or personal local note — is a thread, with a subject, optional composable `:labels`, attached live tools on a horizontal strip, and the messages so far. The user starts a new thread from anywhere (`i` on `desk.Desk` or `ctrl-alt-m` globally) into a real unsent `Thread` using inline `:foo` and `:foo <value>` tokens; while the work runs, the thread's latest message says what is happening now.

## bet A message is the record, a flash is the now
decided: 2026-11-30 · keep explicit `kind="message"` vs `kind="flash"` on agent sends
instead of: a chat stream where everything an agent says has the same weight, or mail where every word is kept.
serves: Keep the work moving.
because: one thread keeps one piece of work together. Its subject identifies the work, and the thread speaks with one voice even when several agents do the work. What asks the user or hands them a result is a `Message`, kept and dealt. Everything else an agent says while it works is a `Flash`, seen if the user is there and gone in twenty minutes.
costs: the user opens `:log` to inspect raw tool calls or subagent prompts, and a flash they did not see is gone.

An agent writes to another agent in a sub-thread or internal message; the user can inspect it in `:log` and never gets a `deal.Card` from it.

## bet The thread asks in a message, when the work itself stops
instead of: attention coming from a mixture of mentions from named agents and notices about their state.
serves: Know what wants them, and where they were.
because: the user only needs what asks for them, returns a result, or reports a work failure (`failed · cargo exited 101`). System-wide runtime causes (unreachable models or empty account allowances) are handled as calm status or a single `needs you` card rather than N stop messages across threads.
costs: a failure still asks when the work itself cannot go on without the user.

## bet Flat threads with composable `:labels`, never projects or channels
decided: 2026-12-01 · delete `Project` as a container/wizard and reject Slack-like channels with shared history; every new thread opens a real unsent `Thread` (flat, or nested via forked tangents) with one unified `Label` concept (`:rho` binds a repo, `:roboman` binds a standing swarm/actor, plain tags compose freely with either, like `:roboman :urgent`; one workspace per thread, and a swarm brings its own) plus 4 value directives (`:repo`, `:dir`, `:model`, `:host`); known tokens highlight cleanly and unknown `:tokens` highlight distinctly while typing
instead of: repo-locked `Project` containers with a 4-step creation wizard, or Slack-like channels with shared channel history.
serves: Turn ideas into work.
because: a repository is not the natural coordinate system for every piece of work, and channels with shared history turn into a feed to scan; one unified `Label` namespace lets repo context (`:rho`) or swarm routing (`:roboman`), plain tags (`:urgent`), and rare inline overrides (`:model fable-high`, `:repo …`) live naturally in the opening words.
costs: cross-thread defaults live in labels and host swarms rather than a per-project settings record.

## journey An idea becomes a merged result
goal: the user turns an idea into merged work.
starts when: the user has an idea.
steps:
1. the user opens a fresh unsent `Thread` (`i` on `desk.Desk` or `ctrl-alt-m` anywhere) and writes with any `:labels` or directives needed, `Start a thread`
2. the user sees the work start, in the thread row's `working` word in `window.Places` (or by filtering `working:`), or by the thread's next message
3. the user opens the thread's ask when it needs something, `deal.Clear what waits`
4. the user answers the ask in its thread (or interacts directly with an agent's `Mock`), `Answer a message`
5. if the user wants to inspect or work beside the agent, they scroll horizontally right to an attached `agents.Terminal` or `agents.Desktop`, or run `:log` for the raw trace, `agents.Work beside an agent`
6. when ready to land on `main`/`master`, the user grants a push lease with `allow main pushes` (`ship-it`), `agents.Allow main pushes`
7. the user reads the result and says done, `deal.Clear what waits`
done when: the work is merged and nothing waits.
day: Turn ideas into work.

## concept Label
decided: 2026-12-01 · unified `Label` concept (binds a repo/dir like `:rho`, a standing swarm/actor like `:roboman`, or a plain tag; plain tags compose with anything, like `:roboman :urgent`, while a thread has one workspace and a swarm brings its own, so a second workspace token or a workspace/runtime token beside a swarm highlights in `design.attention` and holds the send) + 4 reserved value directives (`:repo <url-or-path>`, `:dir <path>`, `:model <runtime>`, `:host <name>`); tokens highlight and act ONLY in user-typed plain Draft prose (never inside `> ` quotes, code spans/fences, or pasted text); known `:tokens` highlight in `design.marked`, unknown `:tokens` highlight in `design.attention` (never minting a label; first send on a fresh thread holds with confirmation); deterministic multi-host resolution (`:host` > swarm's host > repo's host > parent thread's host > first-attached host; `:rho@lab` on collision); `:repo <url>` silently auto-registers `:name`; `create label` makes a plain tag, a `:dir` binding, or a swarm binding, `tag thread` makes a plain tag on the fly, and `remove label` confirms before deleting a bound label
purpose: let the user name where work runs, which swarm/actor picks it up, lightweight labels, or a non-default model right inside their opening words — with one completion namespace and no separate form.
principle: the user opens a fresh unsent thread and writes `:rho fix the flaky clock test` (fresh isolated agent on `rho`, tagged `:rho`), or `:roboman :urgent investigate the queue drop` (routes `roboman`, which works in its own workspace, tagged both), or `:repo git@github.com:org/tide.git :model fable-high audit retries` (clones `tide`, silently auto-registers `:tide` for next time, starts on `fable-high`).
sees: live completion while typing `:` after whitespace/line-start in plain Insert prose (never inside `> ` quotes, code spans/fences, or pasted text; `enter`/`tab` accepts the highlighted completion). Known `:tokens` highlight cleanly in `design.marked`, and unknown `:tokens` (or unknown `:model` / `:host` values) highlight in `design.attention` while typing so typos like `:rhoo` jump out immediately without blocking normal prose (`Note:`, `12:30`, URLs, one-letter emoticons such as `:p` or `:D`, and emoji names such as `:tada:` stay untouched; a token is lowercase). A token that cannot act where it stands also highlights in `design.attention` as it is typed: a second workspace in one thread (`:rho :tide`, or `:repo` beside `:dir`), and `:repo`, `:dir`, `:model`, or a repo- or directory-bound label beside a swarm label (`:roboman :rho`); plain tags beside a swarm stay `design.marked` and tag the thread. What highlights is what acts; sent messages keep their text verbatim. In Normal mode, `:` still opens `window.Commands`.
does:
- route or tag with composable labels (`:rho`, `:roboman`, …): a label bound to a standing swarm/actor joins that swarm to the thread, and the swarm works in its own workspace on its own runtime; a label bound to a host repo/directory provides that workspace; plain tags only tag; omitting any swarm label starts a fresh isolated agent automatically. A thread has one workspace: with two workspace tokens (`:rho :tide`) the send holds and echoes `pick one workspace: :rho or :tide`, and with a workspace or `:model` token beside a swarm label the send holds and echoes that the swarm brings its own; nothing is sent until the user removes the amber token. Host resolution follows one deterministic order: `:host` > swarm label's host > repo label's host > host of the thread started from > first-attached host (colliding labels across hosts complete as `:rho@lab`; a resolved host that is `away` queues and never silently reroutes). Labels carry **no channel history** — they only bind context/routing, narrow `window.Places` search, and scope `:focus`
- pass a value directive (`:repo <url-or-path>`, `:dir <path>`, `:model <runtime>`, `:host <name>` — these four names are reserved and cannot be auto-registered as labels): consumes the next single token as its value. Using `:repo` silently auto-registers a short label from the repository basename (falling back to `:org/name` on collision with another repo or swarm; the same repository by its ssh or https address is one label, and `~` is the host user's home) and echoes `started · :tide` so the label is ready in completion on the very next thread. Unknown `:tokens` never silently mint labels: on a fresh unsent thread, the first send with an amber unknown token holds and echoes `unknown :rhoo · enter again sends as words`
- manage labels (`create label`, `list labels`, `rename label`, `remove label` in `window.Commands`): tucked-away housekeeping. `create label` asks for a name and what it binds: nothing (a plain tag), a directory on the host (`:dir <path>`), or one of the host's standing swarms. `remove label` asks the user to confirm before it deletes a label that binds a repository, directory, or swarm; a plain tag goes at once
rejected:
- a swarm label composing with a workspace or runtime (`:roboman :rho`, `:roboman :model …`) · 2026-12-01 · a swarm owns its workspace and runtime, so those tokens would silently do nothing while highlighting as if they acted
- splitting `Label` and `Standing actor` into two separate concepts · 2026-11-30 · one composable `Label` concept covers repos, swarms, and tags cleanly without `tag/actor` duality everywhere
- restricting `:tokens` strictly to the leading words of line 1 · 2026-11-30 · highlighting known vs unknown `:tokens` live in user-typed plain prose (and ignoring quotes/code/paste) catches typos without rigid placement rules
- nested colon syntax (`:model:fable-high`) · 2026-11-28 · `:foo <value>` is easier to type and read
- prompting "Create label `tide`? [y/n]" on `:repo` send · 2026-11-28 · interrupts the one-step start flow; auto-registering silently obeys `The system does what it can`
- Slack-style channels with shared channel history · 2026-11-28 · channels with history turn into a feed to scan

## concept Thread
decided: 2026-12-01 · flat top-level threads + nested forked tangents (at most one per message, `↳ <name> · N messages`) + local-only sealed private threads (`🔒`) + thread-level horizontal strip for attached `Terminal` / `Desktop` (`alt-h` / `alt-l` and non-chaining sideways swipe, landing in `NOR`); real unsent `Thread` on `i` / `ctrl-alt-m` / `fork`; a thread with messages opens focused on message 1, always on its message column; asymmetric item-level `Read` (`Draft` + `Message`s as siblings, `j`/`k` items, `h`/`l` columns, `enter` steps into a message / `escape` steps back out, single-key `f` hint labels)
purpose: keep one piece of work — or one personal local note — together with its exchange and any live tools attached to it.
principle: the user opens a fresh unsent thread and writes `:rho fix the clock test`; the work asks a question (perhaps with an interactive `Mock`), attaches a live `Desktop` one pane to the right (`alt-l`), ships to `main` once the user runs `allow main pushes` (`ship-it`), and finishes in the same thread.
sees: its subject, optional quiet `:labels` (`:rho`, `:roboman`), `🔒` marker if it is a sealed local private thread, and any active page markers (`muted`, `snoozed until …`, `skipped · 14m`, `ship-it · 28m`, `main push refused · 3m`, `working`, `stopped by you`, `cancelled`, `stuck`) in the top-left title row; on a row in `window.Places`, what waits or the latest words when nothing waits (or `<host> away` when its host is away); open, the editable `Draft` first on row 1, then its messages newest first, oldest last; when an agent attaches a live `agents.Terminal` or `agents.Desktop` at the thread level, a subtle right-edge indicator shows that `alt-l` (or sideways swipe outside a column strip) slides onto it.
has:
- many `Message`
- many `Thread`, each a tangent under a message, at most one per message (shown as a quiet `↳ <tangent subject> · N messages` line beneath the parent message; `f` picks it)
- many attached `agents.Terminal` and `agents.Desktop` on the thread's horizontal strip
- one `Draft` at the top of the thread
does:
- open: one uniform rule everywhere, always on the thread's message column (never on an attached `agents.Terminal` or `agents.Desktop`, which `alt-l` reaches) — (1) opening a full-text match from `window.Places` jumps directly to that matched message/line; (2) if a new message or edit arrived since the user last viewed the thread, open at the top; (3) otherwise restore the thread's scroll position as left. A thread with messages opens in `NOR` with focus on a message, the matched one or else message 1 (the newest), so `f`, `h`, `l`, `y`, `>` and `enter` act on the first key; `i`, `a`, `r`, `A`, `I`, `o` and `O` jump into the `Draft` in `INS`, and `k` steps up onto it in `NOR`. A thread with no messages yet opens in its `Draft` in `INS`
- reply: write in the `Draft` and send with `Message.reply`
- pan horizontally (`alt-h` / `alt-l`, or sideways swipe when not over a multi-column message strip): slide from the thread column onto any attached `agents.Terminal` or `agents.Desktop` on the thread's horizontal strip (arriving safely in `NOR` so an accidental swipe never types into a live shell), and slide left back to the messages (`space` verdicts remain active in `NOR`)
- open raw log (`open log` / `:log` in `window.Commands`): open the thread's raw monospace `agents.Log` stream
- allow main pushes (`allow main pushes [duration]` / `ship-it` in `window.Commands` only): grant a GUI-owned time-bounded lease to push `main`/`master`, as `agents.Allow main pushes`
- rename thread, from `window.Commands` (inline `:rename New title` or prompt): change the thread's subject, on a remote or a `🔒` local thread; a subject the user gave is never replaced by the automatic title
- fork thread, from `window.Commands` (or on a message, or from the `Draft`): open a fresh unsent tangent `Thread` (inheriting `🔒` if forked from a local thread); on a message that already has a tangent, open that tangent instead
- discard thread, from `window.Commands`: remove an unsent thread, or cancel a start still `queued` for its host and remove it, then return to the previous place
- tag / untag thread, from `window.Commands` (or inline `:labels` on remote threads): add or remove lightweight labels on the thread; tagging with a name no label has yet makes it a plain tag
- start a local private thread (`new local thread`, alias `new note`, in `window.Commands`): open a fresh unsent `🔒` local-only thread synced sealed between paired devices, never sent to any remote host (`notes.Local thread`)

## concept Message
decided: 2026-11-30 · agent is primary unmarked reading voice in one calm colour whether read or not, user is muted teal with 2px left gutter bar and 10px of air, no age on a message, no date separators, no history folding, asymmetric item-level `Read` (`j`/`k` steps messages, `h`/`l` steps multi-column pages, `y` copies whole message, `>` quotes whole message, `enter` steps into the message for read-only Helix text selection / `escape` steps back out; `:log` opens the raw log)
purpose: carry an idea, an ask, or a result in the thread's voice, keep it as the record of the work, and let the user answer in the thread.
principle: an agent asks a question (optionally with a `Mock`); the user reads it on top of the thread with earlier words one glance below, and replies in the `Draft` or interacts with the `Mock`.
sees: the words, with the voice told by colour and gutter alone: the agent's message as the unmarked primary reading voice (one calm `design.reading text`, read or not), the user's own message in muted teal (`design.marked`) with a `2 px` teal left gutter bar; a quiet name line above a message from anyone else (or a quiet agent short code when more than one agent has a live message in the same thread); a quiet tag at the end of the text, such as `taken back`; what the message quotes; each image the agent attached, drawn where its words put it (`![alt](path)` with a path the agent can read), no wider than the column. An SVG the agent attached is drawn as a diagram: the host draws it on white, in rho's own font, from its own content alone, and the GUI shows that picture. Any other image is a link to its address, worded with its alt text, and nothing is loaded from it. Never inserts date separator lines or collapses older history.
does:
- ping: every agent `Message` pings the user. It is dealt as a `deal.Card` and reads `waits · 2h` on its row. An agent names the kind of everything it sends, `kind="message"` or `kind="flash"`, with no default, so it decides each time whether the user is needed
- reply: the user's words go into the thread, and every subscribed agent/swarm in it reads them (mid-turn delivery is handled directly by the host harness, so the user does not need a separate cancel step); there is no addressee. With two asks open, the user names the agent in words (or adds a `:label` in plain prose to pull a swarm in; value directives like `:repo`/`:model` only retry on a refused start and are plain words once an agent is running). If no agent exists yet (a refused start), replying retries using the thread's recorded workspace & runtime (with any directives in the reply overriding the failed ones); if an existing agent is `stopped` or `failed`, replying wakes it in its own workset on its own runtime (preserving any `set agent runtime` choice). If the thread's agent is gone (it left the thread or its workset was deleted), the reply is refused: the echo reads `no agent in this thread`, the words stay in the `Draft`, and the card keeps waiting
- edit or delete: agents may change or take back their own messages, except that a message the user has answered stays as it was. A real edit shows no mark on the message, and deals the thread again
- step into `enter` (and `escape` back out): enter this single message with a read-only Helix cursor for exact `v`/`w`/`y` copy or `>` quote selection (or, on a `🔒` local thread, pull this entry into `Draft` to edit or delete)
rejected:
- opening a workset transcript by pressing `enter` on a message · 2026-11-30 · `:log` is enough; `enter` on a message steps into that message instead
- `Private reply` (`alt-r`) margin remarks under a message · 2026-11-30 · unused by the owner; personal memory lives in `🔒` local private threads
- automatic turn-boundary `Message`/`Flash` split · 2026-11-30 · explicit `kind="message"|"flash"` works well and stays
- a required `## proof` section on every result message · 2026-11-26 · rigid templates fight different kinds of work
- replacing conversational request-response threads with a rigid mutable casefile state machine · 2026-11-26 · back-and-forth brainstorming and follow-ups need real conversation
- kinds of message, `ask`, `result`, and `fyi` · 2026-11-20 · one yes or no, whether the message pings, does the job; a result waits like an ask
- a relative age on each message and flash in a thread · 2026-11-28 · the user found it useless there; `window.Places` and the card say how long a thread waited
- a message that is kept but does not ping · 2026-11-21 · anything worth the record is worth a card; progress is a `Flash`
- a `## recap` section on a cold message · 2026-11-21 · with newest first, the context is one glance below
- a reply with an addressee · 2026-11-21 · every agent in the thread reads the user's reply

Agents can search remote work messages (never `🔒` local private threads). A message written while the host is away waits on the device and goes out when the host is back. A newly started thread that its host has not taken yet (sent offline, or still being set up) enters `window.Places` MRU immediately and reads `queued` on its row, never `unsent`, until the host's thread takes its place; `discard thread` cancels it. Until the host titles it, its subject is its first line without the leading `:tokens`; the host titles it from its opening words soon after it starts.

## concept Mock
decided: 2026-11-30 · agent-authored HTML/Preact islands can run anywhere in an agent thread (mainly `Message`, allowed in `Flash`) and can send input/events directly back to their **own originating agent/thread** (no special cases between click and background JS); island JS runtime dies immediately when switching away to another thread; island events do NOT clear a waiting card; inputs use plain browser typing (no Helix), `tab` stays inside the mock, `escape` exits straight out, top-right badge shows `MOCK` (never `INS`); strictly isolated from other threads, local private threads, network/files/clipboard, and privileged rho verbs (`allow main pushes`, SSH); disabled/read-only on untrusted external messages; picked with single-key `f` hint labels
purpose: let an agent show a live interactive page inside its message — such as a decision deck, visual lab, form, control, or chart — and receive the user's choices or measurements straight back without re-typing in prose or running a separate browser server.
principle: an agent puts a 5-variant layout picker or form in its message as a `Mock`; the user presses `f` to pick controls right inside the thread, clicks their choice, and the mock sends the selection directly back to that agent in the thread.
sees: the page drawn in place between the message's words, as tall as its content, in the thread's colours and the user's font at the thread's size and rows, its buttons, fields and tables too, unless the mock styles itself; once stopped, its last drawing stays to be read, with one quiet line under it, `mock stopped: busy for more than 2 s`, or `mock stopped: it failed` when it broke, and nothing in it answers keys or the mouse. A mock written inside a list or a quote, or in the user's own message, shows as its code.
does:
- pick by label `f` (single key at Thread `Read` level): every link, folded quote, tangent, and `Mock` control in view shows a short label of home-row letters (a bigger target gets a shorter one); typing a label presses that control, opens that target, or focuses a mock input (`MOCK` mode) until `escape`
- press a control with the mouse or a label: it runs and holds the mock's focus ring, and the keys stay the thread's in `NOR`, so `j`, `/`, `space` and every other key act on the thread; `enter` presses the control holding the ring again, and `escape` takes the ring away
- type into a field clicked or picked: plain browser typing (no Helix keys) with the top-right mode badge reading `MOCK` (never `INS`, so an island can never impersonate a rho prompt); `escape` exits straight to `NOR` (`i` always jumps to `Draft`, never back into a mock field; `enter` re-enters a ringed mock field)
- move `tab` / `shift-tab` while inside a mock: cycles strictly across that mock's own controls (never jumping out to `desk.Desk`)
- talk back to its own agent/thread: an island authored by a host agent may send structured input/events back to its own originating agent/thread (on click/input or from background JS, with no special cases); island events do not settle a waiting card on their own (a reply or verdict settles it). When an island sends faster than its agent takes, the newest value wins and older ones are dropped; a value sent as the island loads goes once, not again on each visit; while the thread's host is away, a click is not sent and the echo says so. The island's JS runtime is killed immediately when switching away to a different thread. It can never reach other threads, local private threads, or privileged rho verbs (`allow main pushes`, SSH)
- stop by itself: a mock that keeps working for more than two seconds at a stretch, or that holds too much memory, is stopped, and the thread never waits for it
- reach nothing outside: a mock loads nothing from the network or the user's files, opens no file picker or link, and cannot read or write the clipboard. Islands in untrusted external messages (e.g. future third-party inbound messages) cannot send back

## rule a message's markup never acts outside its island
when a message's words hold raw HTML tags or a link to a script, then the user sees the tags as typed text and the link as dead text; only a fenced `Mock` island runs, inside its own sandboxed document, able at most to send events back to its own originating agent/thread while that thread is in view and never to trigger privileged rho actions.

## rule a long message reads as a strip of columns
when a `Message` is taller in one column than the thread's visible height less a row above and below, then its words are laid out in columns 32 px apart, two of which fill the words' box from its left edge to 24 px in from the window's right edge, or two `design.prose measure`s wide where the window is wider than that: about 594 px each on a 1280 px window, and one column the box's width where two would be narrower than 520 px. When they fit in two columns within that height, the two are balanced as tall as the words need, and nothing scrolls sideways. When they need three or more, the columns go on past the second as a strip that scrolls sideways: they are that height, or lower down to three quarters of it where that fills the last column better. While columns go on past the box's right edge, a chevron most of a row tall (`18 px`) in `design.attention`, with a fainter bar the strip's height along its edge, sits in the right margin beside the strip, and a matching pair in the left margin while columns are hidden past its left edge. The height follows the window as it is resized. At the Thread item level, `h` and `l` step sideways a column at a time across the focused message's strip (and when stepped into a message via `enter`, `j` off a column's last line goes to the next column's first line and `k` back), so it always rests on columns' edges. A sideways wheel or trackpad gesture over a column strip scrolls only that strip and never chains into panning to attached `Terminal`/`Desktop` panes; when the wheel or trackpad leaves the strip within a quarter of a column of resting on columns' edges, it settles there in a short eased scroll once the wheel is still: after the fingers lift, after momentum ends, or after a mouse wheel's notches stop; further away, it stays where it was left, and a gesture still moving is never pulled. In a strip, a `Mock` goes across the two columns of the page it falls in, at their top; in two balanced columns, across both between the words around it. Code wraps in its column like the words. An image wider than its column keeps its width up to 1.4 columns: it starts at its column's left edge and hangs into the next column, whose lines beside it start a column gap past its right edge, the lines below it at the column's edge, nothing under it. An image wider than that, alone in its paragraph, goes across the columns of its page like a `Mock`, as wide as it is up to their width; one among words is shrunk to its column, as is one in the last column, with no column to hang into.
why: a long message read down the window pushes the rest of the thread out of view; in a strip of readable columns it keeps one window's height, and the edge of the next column says there is more. An image shrunk to a column loses detail that a little of the next column's room would keep, and the words still flow beside it; past 1.4 columns, so little of the next column is left beside it that the image reads better across the page. A strip a little off columns' edges shows a sliver of a column at each side, which the wheel's inaccuracy, not the user, chose.
rejected:
- scrolling sideways only as far as shows the point's column · 2026-11-29 · it leaves part of a column at the left edge; resting on column edges shows whole columns
- code going across the columns like a `Mock` · 2026-11-29 · it wraps in a column, and moving it to a page's top would take it out of the words that explain it
- a strip for every message taller than twenty rows, 624 px high · 2026-11-29 · a message that fits the window in one column, or in two, reads better whole than in a strip; the window's height, not a fixed one, says what fits
- a quiet line under the strip saying which columns show, `columns 1–2 of 6` · 2026-11-29 · it read as clutter; the third column's edge already says there is more
- every strip as tall as the thread's view · 2026-11-29 · a strip whose last column is nearly empty reads better a little lower with its columns evened out; two columns are balanced whole, as they never scroll sideways
- the wheel always settling the strip on the nearest columns' edges · 2026-11-29 · a strip left between edges on purpose, to see the end of one column beside the start of the next, would be pulled away from what the user was reading; only a near miss is corrected
- every image shrunk to its column · 2026-11-29 · an image a little wider than a column lost its detail while the next column had room beside it
- an image in the last column going across the page like a `Mock` · 2026-11-29 · it would move to the top of a new page of columns, away from the words about it; shrunk, it stays where they put it
- a strip from 24 px in from the window's left edge · 2026-11-29 · one words box, laid out by Blitz, holds every message, so its columns start where its one column does
- a small `design.quiet` chevron beside the strip · 2026-11-29 · the user missed it; an `attention` chevron and a bar the strip's height read at a glance
- columns as wide as the box allows on any window · 2026-11-29 · on a wide window their lines ran past the prose measure, ragged and with wide gaps between them
- the edge of a third column showing at the strip's right, its columns 520 px wide · 2026-11-29 · the space it took made every column narrower; two columns fill the box, and a mark in the margin says that more follow

## concept Flash
purpose: let an agent say what it is doing or about to do, for the user who happens to be there, without a card and without a trace.
principle: an agent writes `I plan to drop the cache layer, say no in 20 min` and starts; the user who is in the thread replies `no`, and the agent changes course; the user who is away never sees it, and the thread does not grow.
sees: the words in `design.quiet` under the draft, newest first among the thread's messages; one open flash per agent, with its earlier fresh flashes folded under it as `+2 earlier`; on the thread's row in `window.Places`, the newest flash's first line as the latest words.
does:
- post, by an agent with `kind="flash"`: show it in the thread for twenty minutes from its first post, longer while it is the thread's newest item from either side; it goes when the clock has run and something newer exists, a message or a flash from anyone; then it is gone from every device, not kept as history
- reply: the user's reply is an ordinary `Message` to the thread; it does not keep the flash
- edit: the agent can change its words; the clock runs from the first post
rejected:
- one flash per agent, each replacing the last · 2026-11-21 · they vanish anyway; folding the earlier ones costs nothing and keeps a short plan readable
- an `ephemeral=True` flag with `False` as the default · 2026-11-21 · a default lets the model skip the choice; a required `kind` makes it pick one every time
- an `expires_in` parameter · 2026-11-21 · one clock is easier to trust than a number each agent tunes
- a flash that fades on its clock even while it is the newest thing in the thread · 2026-11-21 · the user who opens the thread an hour later still wants the last state of the work; the next message or flash replaces it
- a soft ask, a flash that pings and takes its card with it when it fades · 2026-11-21 · what needs the user is a `Message`

## concept Draft
decided: 2026-12-01 · full Helix `Write` surface on row 1 of every `Thread` (including fresh unsent threads — no draft stuck on `Desk`), 2px teal left gutter bar, zero `reply` placeholder text, `enter` sends in `INS` and `NOR` (`ctrl-enter` alias) and `shift-enter` never sends (a newline in `INS`; Helix `o`/`O` in `NOR`), a pasted clipboard image attaches to the message, live highlight on known vs unknown `:tokens` in user-typed plain prose only
purpose: keep what the user wrote in a thread (sent or unsent) and has not sent yet, so leaving the thread loses nothing.
principle: the user is halfway through an answer or a fresh unsent thread when a card chimes; they deal it and answer it (the half-written thread is never Smart-Skipped); later, on the same device, they return and the half-written draft is still waiting, even after a restart.
sees: the unsent text in muted teal (`design.marked`), with a `2 px` teal bar in the left gutter, on row 1 at the top of a `Thread`, set apart from the newest message by space alone (no divider line); when empty, shows no placeholder word at all — just the teal left gutter bar and cursor on a clean empty line. Known `:tokens` highlight cleanly, and unknown `:tokens` or tokens that cannot act where they stand (`Label`) highlight in `design.attention`, while typing in plain prose (never inside `> ` quotes, code spans/fences, or pasted text). A pasted image shows in place until the message is sent. When a thread draft's last line scrolls above the window, the draft becomes a `window.Edge-stuck excerpt` at the top edge, where the whole top zone of the window becomes one borderless canopy in its lifted tone (`design.Draft`).
does:
- edit `i`, `A`, `o`: write in place (full Helix `Write` surface); `escape` returns to Helix Normal inside `Draft`, and `j` past its last line steps down onto message 1
- newline `shift-enter` (while typing in `INS`), or `o` / `O` (in Helix `NOR`): insert a newline in the draft; `shift-enter` in `NOR` does nothing and never sends
- paste an image: pasting an image from the clipboard while writing shows it in the draft, and it goes with the message as an attachment on send
- quote `>` on a focused message (whole message) or on a selection after stepping into a message via `enter`: insert those lines with `> ` in front in the draft (inside the editable `Draft`, `>` stays normal Helix indent)
- send `enter` in `INS` or `NOR` (or `ctrl-enter`; when `:token` completion is open, `enter`/`tab` accepts the completion instead): in an existing thread, the words become the newest message right below the empty draft with nothing scrolling; in a fresh unsent thread, starts the work as `Start a thread` (or saves the first entry in a `🔒` local private thread)
- undo `u`, redo `shift-u`: the editor's undo while writing
rejected:
- holding a single-slot new-thread draft on `desk.Desk` · 2026-11-30 · real unsent `Thread`s allow multiple half-written ideas, keep `Desk` a pure glance, and avoid Desk chime suppression
- a `to:` / `in:` / `on:` header form for starting work · 2026-11-28 · replaced by inline `:foo` / `:foo <value>` tokens inside a real unsent `Thread`
- a separator line between the history and the draft · 2026-11-20 · the draft is the next message; a line of chrome costs more than it says
- the draft at the bottom of the thread · 2026-11-21 · newest-first puts the draft at row 1

Each thread has one draft on each device, not shared with other devices; a half-written reply is searched in `window.Places` alongside messages. An unsent thread left empty (or with only auto-carried repo labels and no user words) disappears from `window.Places` as soon as the user leaves it.

## screen Thread
decided: 2026-12-01 · subject, quiet `:labels`, `🔒` (if local), and active markers (`muted`, `snoozed until …`, `skipped · 14m`, `ship-it · 28m`, `main push refused · 3m`, `working`, `stopped by you`, `cancelled`, `stuck`) in top-left title row; row 1 `Draft` (`Write` Helix surface, `enter` sends, `shift-enter` newline and never sends) with zero placeholder; opens focused on message 1 (or in the `Draft` in `INS` when there are no messages), always on the message column; asymmetric item-level `Read` messages below (`128 ch` sheet from the `36 px` left `design.sheet edge`, not centered, 2026-11-29; `80 ch` wrap; `j`/`k` steps items, `h`/`l` steps columns, `enter` steps into a message / `escape` back out, single-key `f` hint labels over links/folds/tangents/Mock controls; no ages, no date separators); `alt-h`/`alt-l` (and non-chaining sideways swipe) to attached live `Terminal`/`Desktop` landing in `NOR`
answers: what is this piece of work waiting for from the user?
shows:
- top-left title row beside the notch: `Thread` subject, quiet `:labels` (`:rho`, `:roboman`), `🔒` when local-only, and any active marker (`muted`, `snoozed until …`, `skipped · 14m`, `ship-it · 28m`, `main push refused · 3m`, `working`, `stopped by you`, `cancelled`, `stuck`) — omitting model name and `waits · age`
- inside the `128 ch` sheet from the `design.sheet edge` (every line soft-wraps at `80 ch`):
  - the `Draft` (`Write` surface) first on row 1 (`2 px` teal left gutter bar, space alone below), or stuck to the top edge as the unified tonal canopy while scrolled
  - the `Message` list (`Read` surface, item-level) newest first: agent messages as unmarked primary reading voice, user messages in muted teal with `2 px` teal gutter bar, inline `Mock` HTML islands, attached images/SVGs, folded multi-line quotes, and quiet `↳ <tangent subject> · N messages` lines (one per message at most); no ages, no date separators, no collapsed history
  - the fresh `Flash` of each agent in `design.quiet`, newest first among messages, with earlier fresh flashes folded under `+2 earlier`
- on the thread's horizontal strip (to the right of the message column): any live `agents.Terminal` or `agents.Desktop` attached by the thread's agents or user, reached via `alt-l` (or sideways swipe outside a column strip)
states:
- empty: a fresh unsent `Thread` — empty `Draft` in `INS` ready for opening words and `:tokens` (disappears when the user leaves it empty)
- loading: locally cached messages if available, or `connecting to <host>…` while syncing
- partial: available messages with quiet `<host> away` note in the status line when offline
- error: the thread is unavailable on an unreachable host
- full: follows `Thread.open` — full-text match jumps to that line; unseen message or edit opens at the top; otherwise restores scroll as left; focus rests on the matched message or message 1, in `NOR`
keys:
- `i`, `a`, `r`, `A`, `I`, `o`, `O` on a message: focus and edit `Draft` (`Write` Helix surface); `enter` (or `ctrl-enter`) in the `Draft`: `Draft.send`; `shift-enter` in `INS` (or `o`/`O` in `NOR`): newline
- `j`, `k`: step between `Draft` and `Message` items (and scroll if an item ever exceeds screen height); `j` off `Draft`'s last line steps onto message 1
- `h`, `l`: step sideways across columns of the focused multi-column `Message`
- `ctrl-d`, `ctrl-u`, `ctrl-b`, `ctrl-f`, `gg`, `G`: scroll thread history (without pulling focus out of `Draft` when using `ctrl-u`/`ctrl-d`)
- `y`, `>`: copy or quote the focused `Message` whole
- `enter` on a focused `Message`: step into that message (read-only Helix cursor for exact `v`/`w`/`y`/`>` selection, or edit entry on `🔒` local thread); single `escape` steps back out to the message level
- `/`, `?`, `n`, `N`: search thread text (echoes `search wrapped` on wrap)
- `f`: single-key home-row hint labels over every interactive target in view (links → `browser.Page.open`, folded quotes / `+N earlier` → toggle fold, `↳` tangent line → open tangent, `Mock` controls → click or focus `MOCK` input)
- `alt-h`, `alt-l` (or sideways swipe when not over a multi-column strip): slide onto an attached `agents.Terminal` or `agents.Desktop` (arriving safely in `NOR`) and back
- `space`: silent `window.Screen` prefix (`space f` places, `space u` undo, `space m` mute and `space s` → `:snooze thread ` on any thread, `space d` done on a waiting or skipped thread), working in `NOR` across the thread and its horizontal attachments (verdicts settle only through the last message actually seen in the message column)
- `:`: `window.Commands` (including `:log` and `:ship-it` / `allow main pushes`)
- `space-j` (`ctrl-j`), `tab`, `q`: `window.Screen`
starts: `Answer a message`, `Start a thread`, `agents.Work beside an agent`, `agents.Allow main pushes`
captures: [asking message](design/laptop-card.png), [an outcome with its proof](design/laptop-proof.png), [an older thread with history](design/laptop-reading.png), and [the notice in a stuck draft](design/laptop-reading-notice.png).
rejected:
- a flat character cursor walking continuously across rendered HTML messages and `enter`-on-message opening a transcript · 2026-11-30 · asymmetric item-level `Read` (`j`/`k` items, `h`/`l` columns, `enter` in / `escape` out for exact selection, single-key `f` hints) + `:log` is cleaner on HTML/Blitz
- staged push/fetch approval cards embedded below the Draft · 2026-11-30 · replaced by GUI-owned `allow main pushes` (`ship-it`) leases via `Commands`
- oldest message first, the draft at the end · 2026-11-21 · newest first keeps the draft at row 1
- side-by-side splits with transcript or thread list · 2026-11-20 · one screen at a time; live tools sit on the thread's horizontal strip

A reply from a waiting thread settles the visible waiting card whether the thread was opened by the deal or by name, and stays on the thread; the next card waits for `deal.Card.deal`.

## flow Answer a message
runs: 100 a day
day: Keep the work moving.
when: an agent thread has something that asks for the user, or the user opens a result
want: read what arrived and answer in place if needed
so that: the work gets the user's words and the message no longer waits
steps:
1. the user opens the thread by the deal or by name and reads what arrived since their last message
   - when there is nothing to say, the user gives `deal.Verdict.done` and stops here
   - when the message includes an interactive `Mock`, the user presses `f` to interact directly and let the mock send input back to the agent (note: mock events do not clear a waiting card on their own; reply or `space d` settles it)
2. otherwise, the user writes and edits an answer in the `Draft` at the top of the thread
3. the user sends the answer with `Message.reply` (`enter` / `ctrl-enter`); the reply settles the waiting card on this device even while it waits to be delivered. If the host refuses it, the card returns and the unsent answer stays in the thread, marked `not sent`; `write reply again` in `window.Commands` takes it back into the empty `Draft` to change and send again.
system: opens on the message column at the top when new messages arrived (else restores scroll), focused on the newest message in `NOR`, with messages below newest first. The user's last message separates what arrived since they wrote from earlier history. The thread keeps the draft if the user leaves. The reply is delivered by the host harness to every subscribed agent/swarm in the thread, waking any stopped/failed agent in its own workset & runtime.
user: the words of the answer, a `Mock` interaction, or done when there are none.
cases: a question answered after a day away; a result with an interactive `Mock`; replying after returning via `window.Places`; replying while the host is away (queued offline).

## flow Start a thread
decided: 2026-12-01 · `i` on `desk.Desk`, `ctrl-alt-m` anywhere, or `fork thread` opens a fresh unsent `Thread` in Insert mode (multiple unsent threads allowed; disappears when left empty; `discard thread` removes one, or cancels a `queued` start); `ctrl-alt-m` carries repo labels only (never swarms, and nothing from `🔒` local threads), while `fork` carries all labels (and inherits `🔒`); inline composable `:labels` and value directives with live known/unknown highlight in plain typed prose only; `enter` sends (`shift-enter` newline); no `Project` wizard and no `Idea` form
runs: 12 a day
day: Turn ideas into work.
when: the user has an idea or task, on `desk.Desk` or anywhere else in the window
want: turn it into running work in one step without picking modes or filling out a form
so that: work starts immediately and the user can carry on where they were
steps:
1. the user presses `i` on `desk.Desk` or `ctrl-alt-m` (`new thread`) from any screen; a fresh unsent `Thread` opens in Insert mode (`ctrl-alt-m` from a remote thread pre-fills its repo labels only — never swarm labels — as visible text that still counts as empty until edited; `ctrl-alt-m` from a `🔒` local thread opens a blank remote thread carrying nothing; `fork` carries all labels and inherits `🔒`)
2. the user writes in the `Draft` (full Helix `Write` surface), optionally using inline `:tokens` in plain prose with live completion and known/unknown highlighting:
   - composable `Label` tokens (`:rho` repo/workspace, `:roboman` standing swarm, plain tags); omitting any swarm label starts a fresh isolated agent automatically
   - value directives (`:repo <url-or-path>`, `:dir <path>`, `:model <runtime>`, `:host <name>`) when pointing at a new repo, directory, non-default model, or non-default host
3. the user sends with `enter` (or `ctrl-enter`; if an amber unknown `:token` is present, first send holds and echoes `unknown :rhoo · enter again sends as words`; with two workspaces, or a workspace or `:model` beside a swarm label, the send holds until the user removes the amber token, echoing for example `pick one workspace: :rho or :tide`); the thread queues durably and enters `window.Places` MRU immediately, reading `queued` until its host takes it (using its first line without leading `:tokens` until titled); the opening words leave the draft, any words typed after `enter` stay in the thread's `Draft`, and the echo names the started thread (and any newly auto-registered label such as `started · :tide`). If a start is refused by the host before an agent exists, the placeholder thread shows a `failed` stop (`agents.a refused start leaves a message`) and replying retries with any corrected directives overriding the failed ones
system: parses inline `:labels` and `:foo <value>` directives from plain typed prose only (ignoring quotes, code, and paste), resolves host by deterministic order (`:host` > swarm > repo > parent thread > first-attached), routes to named swarm labels or starts a fresh isolated agent (in a clone of the named repo, the named directory, or a scratch workspace), silently auto-registers a short label when `:repo` is given, and preserves explicit directives for retry if the start fails. The host titles the thread from the start of its opening words as soon as it starts (retrying if the model is briefly unreachable) and never replaces a subject the user gave with `rename thread`. An unsent thread left empty disappears when the user leaves it.
user: the words and, when non-default, any inline `:labels` or directives.
cases: a plain thread with no tokens (fresh general agent); `:rho` tagging + cloning `rho`; `:roboman :urgent` composing swarm + plain tag; `:roboman :rho` holding with `:rho` amber; `:rho :tide` holding with `pick one workspace: :rho or :tide`; `:repo git@github.com:org/tide.git` auto-registering `:tide` silently; `:model fable-high` overriding runtime inline; typing typo `:rhoo` highlighted amber and held once on send; holding two unsent threads in `Places` (`unsent:`) at once; offline queuing (`queued`), then `discard thread` on the queued start; a `ctrl-alt-m` thread holding only carried labels never starts an agent.
rejected:
- holding a single-slot new-thread draft directly on `desk.Desk` · 2026-11-30 · real unsent `Thread`s allow multiple drafts, preserve Desk's chime suppression and pure glance, and remove return-destination state
- a separate `Write an idea` screen with `to:`, `in:`, and `on:` header lines · 2026-11-28 · replaced by a real unsent `Thread` with inline `:tokens`
- a 4-step `Start a project` wizard · 2026-11-28 · replaced by composable `:labels`, auto-registered `:repo` labels, and inline `:model` overrides

## rule the last message stays live
when an agent has already sent a `Message` since the user's last message in the `Thread`, then rho refuses another from that agent, tells them which message to edit, and points them at `kind="flash"` for anything that does not need the user. Other agents can each send one message. A `Flash` never occupies the live message slot. A message that was deleted or taken back no longer occupies that place. A real edit shows no mark. An unchanged ask does not deal again after `done`; changed words do. A reply is read by the thread's agents and settles the thread through the latest message visible when the user replied, freezing the messages already answered. A different question forks under the message that raised it. An agent-to-agent message stays in the thread without lighting the deal.
why: a thread of ten messages that each supersede the last is a feed; each agent has one place for current words, and the flash is where the rest goes.
rejected:
- a second send merges in place · 2026-11-21 · the agent has to choose to edit its existing message; another send must not silently change it
- a cold message carries a `## recap` · 2026-11-21 · see `Message`

## rule new messages land below the draft
when a new `Message` arrives, the user's own or an agent's, or the newest message is edited, then it takes its place right below the `Draft` and the view does not jump. With the window at the top, the user sees it at once and older messages move down. With the draft stuck to the top edge, the view stays where it is, and for an agent message the stuck draft shows a quiet `↑ new` at its right end until the user scrolls back to the top. Until then the user has not seen it: a reply or `deal.Verdict.done` leaves it waiting.
rejected:
- history pushes up to keep the draft in place at the tail · 2026-11-21 · the mirror of this rule for the oldest-first order

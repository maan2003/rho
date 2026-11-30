# agents

Agents do the work behind a `Thread` inside a host-side **Workset**. A workset is strictly internal — never listed in `Places`, with no `:worksets` dashboard. Everything is named by `<label> · <thread subject>` (or `<thread subject>`), adding a quiet short code (`eng-q9tz`) only when more than one agent speaks in the same workset.

## Agent controls (`Commands` anywhere)

Every control acts on the open thread's agent by default (or takes an inline target/value override):
- `set agent runtime` (`:model sol-medium`) — switch model/effort; default on new threads is host default (`opus-high`) unless overridden with `:model`.
- `stop agent` (`kill`) — ends work cleanly, marks thread `stopped by you` (no message); a later reply wakes it in its own workset & runtime.
- `cancel agent request` (`kill` / `abort`) — stops the in-flight model request.
- `rewind agent` — takes back the last turn (withdrawn messages stay readable as `taken back` and no longer deal).
- `compact agent` · `reset agent cache`.
- While the host is `away`, echoes `the agent's host is away`.

## Raw `:log` (`open log`)

Stripped-down monospace `tail -f` event stream for peeking at raw tool calls and subagent prompts — opened via `:log` only (never `enter` on a message, never in `Places`, no heavy chrome or per-step rewind).
- **Display:** `<workset label> · log` + runtime/activity (plus `↑ new` if a newer message arrived in the thread), 1 line per event (`time · agent · kind · summary`), live-tailing at bottom (`G` re-attaches tail).
- **Keys:** `j`/`k` step lines · `enter` or `f` expands raw payload (`escape` collapses) · `]e`/`[e` jump errors · `/`/`?` search · `s` or `:filter` opens `Prompt` to filter by subagent/`prompt`/`tool`/`error`/text · `space` verdicts (respecting seen-through watermark) · `q` returns to thread column.

## Thread-attached `Terminal` & `Desktop`

Host/workset live tools attach directly to their `Thread`'s horizontal strip (never cluttering `Places`; no bare laptop-owned terminals). Agents can attach them, or you can open one via `open terminal` / `new terminal` / `open desktop`.
- **Navigation:** `alt-h` / `alt-l` (from any mode) or sideways swipe outside a multi-column message strip slides over and back. Panning onto a tool (or restoring at startup) always lands safely in **`NOR`** so an accidental swipe never types into a live shell; `i` or click enters `Guest` `INS`; `escape` returns to `NOR`; `physical-escape` forwards literal `escape`; `q` or `alt-h` returns to thread column. Panning away leaves the session running on the host.
- **Terminal:** fills the window below `<workset label> · term <n>` + title (`↑ new` if newer thread message arrived), switches the window to the terminal's monospace face, supports `j`/`k`/`ctrl-d`/`ctrl-u`/`gg`/`G` scrollback and `/`/`?` search in `NOR`, `ctrl-shift-v` paste in `INS`.
- **Desktop** (network hosts only): live scaled remote app; `draw on desktop` freezes the frame to annotate in red (`u` undo, `y` copy, `escape`/`back to live` resumes). Releases held keys/buttons when the window loses focus.
- **Verdicts from tools/`:log`:** `space m` and `space s` act on the thread; `space d` settles only through the newest message actually seen in the thread's message column (if a newer ask arrived, `↑ new` shows and `space d` slides to the message column and echoes instead of silently settling it).

## `allow main pushes` (`ship-it`)

Fetches and feature-branch pushes run freely through scoped host credentials (`octo`). Protected-ref mutations (**`main`/`master` pushes, git tags, and PR merges via `octo`**) require an active GUI-signed time-bounded lease.
- **Granting:** run `allow main pushes [duration]` (weighted alias **`ship-it`**, default `30m`, e.g. `:ship-it 2h` / `:ship-it 2d`) **strictly via `:` Commands** (never inline in message text). Multi-thread shared worksets are allowed.
  - Defaults to the thread's most recently refused repo if any.
  - Grants directly when unambiguous for a single workset + repo; opens a `Prompt` showing exact `(workset / agent id, repo)` (noting shared threads when a workset spans multiple threads) whenever ambiguous or shared.
- **Visibility & revocation:** title row shows `ship-it · 28m` while active (`ship-it:` filter in `Places`); `revoke main pushes` ends it early. Neither an agent, a `Mock`, nor quoted draft text can invoke or spoof a lease.
- **Refusal:** an unleased protected push/merge is refused immediately, recorded on the thread (`main push refused · 3m` in title row), and the agent asks in a normal `Message`.

## System-cause stops vs work failures

- **Work failures** (`failed · cargo exited 101`) or **refused starts** (bad repo/dir/model/host) stay thread messages/cards; replying retries (with corrected tokens overriding failed start directives).
- **Transient unreachable model (`stuck`):** agent keeps retrying automatically; thread shows calm `stuck` marker (`stuck:` in `Places`, `<host> · <provider> stuck · N` in Top-Right Global Status Bar) and clears itself on recovery — zero stop-card spam.
- **Permanent upstream failure** (revoked key, retired/invalid `:model`, or prolonged outage past threshold): escalates to **one** card per cause (never N).
- **Empty Claude allowance:** surfaces **one** per-account `needs you` card across attached hosts opening `usage.Chart` (see [usage.md](usage.md)).

## Decided & rejected

- **Decided (2026-11-30):** Delete `:worksets` screen, `Change` (`open diff`), `Shell` (`rho-shell-view`), laptop-owned terminals, staged push/fetch approvals (`asks.rs`, `space a`/`space x`, `CardKind::Approve`), heavy `Transcript`, `enter`-on-message transcript open, and `rewind agent to here`; Commands-only `allow main pushes` (`ship-it`) covering `main`/tags/PR merges with multi-thread worksets allowed; minimal raw `:log`; thread-level horizontal `Terminal`/`Desktop` via `alt-h`/`alt-l` landing in `NOR`; calm `stuck` + single per-account allowance card.
- **Rejected:** Inline `:ship-it` in draft text (quote/paste injection risk); synchronous 60s approval pop-over; ad-hoc `finish work` command; `idle` agent state; posting N stop messages for one upstream outage.

## Later (`todo`)

- **Workset lifecycle & cleanup** (2026-11-27): Clean archival/pruning of finished clones and tools.
- **Meta-agent / supervisor** (2026-11-27): Detecting silent/spinning agents (e.g. ending a turn with flashes only and no message).

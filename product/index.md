# rho

rho is one window where one person works with many AI agents, keeps private personal notes, and handles the rest of their inbound world. It hands you the next thing that needs you, lets you start new work from anywhere in one step, and lets you inspect or step beside the work without leaving the window.

## Who it is for

One user on a 13" laptop (`MacBook Air M2`, Asahi Linux + Niri), living in rho 8–10 hours a day. You move constantly between threads (with their attached terminals and desktops), sealed local private threads, and pages in rho's browser — rarely editing code by hand.

One place fills the window at a time. While you are in one place, rho keeps track of everything else: what waits and since when, your verdicts, your unsent drafts (per device), and where you were.

## Daily jobs (in priority order)

1. **Keep the work moving** — answer asks, review results, steer or unblock agents, and know when work fails.
2. **Turn ideas into work** — start an agent on any repo or swarm in one step from anywhere.
3. **Answer the world** — Slack, email, and external pings *(parked under `todo:` in [slack.md](slack.md))*.
4. **Reach anything** — live host terminals, desktops, and the local browser for whatever has no dedicated screen yet.
5. **Keep personal memory** — rare; sealed local private threads (`🔒`) on your own devices.

Under all five, all day: **know what wants you, and get back to where you were in one move.**

## Core laws

- **Personal software for the long run.** rho has one user. We happily choose unusual designs that take longer to learn when they are faster and calmer after months of daily use.
- **rho remembers, so you don't.** Waiting cards, verdicts, drafts, scroll positions, and agent states live in rho — never in your head. Defaults are chosen once in the product; nothing adapts mysteriously on its own.
- **One place, in focus.** Nothing outside the open screen pulls at your eyes. A single gentle chime for active `<1h` threads, due local reminders, or an allowance card blocking live work is the only interruption allowed. No `●` waiting lamp, no cold-backlog chimes.
- **Rare power, tucked away.** Keep common flows short and clean; put rare actions in `:` Commands by natural name.
- **The system does what it can.** Never make the user answer a question or click a step the system can resolve safely on its own.
- **Moving costs nothing.** Pure MRU navigation (`space f` Places, `tab` Desk, `space-j` Deal) — any place is one name away, the previous place is one gesture away (except after a batch of cards, when you name where to go), and nothing is lost in the place you left.

## Four surfaces, one key grammar

Every screen in rho is built from four surfaces, with consistent keys and no modal dialogs:

- **`Write` (`Draft`):** Full Helix editor (`INS` ↔ `NOR`). `enter` sends (`ctrl-enter` alias), `shift-enter` inserts a newline (`o`/`O` in `NOR`), `j` past the last line steps down onto the first message.
- **`Read` (`Thread` messages, `:log`, `Usage`):** Asymmetric item-level navigation — no flat character cursor walking across HTML, images, or widgets. `j`/`k` steps items, `h`/`l` steps multi-column pages, `enter` steps into an item (read-only Helix selection inside one message, expanded payload in `:log`, edit entry in a `🔒` local thread, switch account on `Usage`) and single `escape` steps back out. `/`/`?` searches (echoing `search wrapped`), and single-key `f` puts home-row hint labels on every clickable target in view.
- **`Guest` (`Terminal`, `Desktop`, `Page`, focused `Mock` input):** Live raw keys until `escape` drops to rho `NOR` (`physical-escape` forwards literal `escape` to the guest). `Mock` inputs use plain browser typing (no Helix), keep `tab` inside the mock, and show mode **`MOCK`** (never `INS`).
- **`Prompt` (`Places`, `Commands`, follow-up questions):** Single-line input with completion (`escape` cancels, `ctrl-u` clears).

## Trust zones

- **Everything displayed is untrusted** (agent output, transcripts, HTML mocks, Slack). Nothing displayed acts on rho without the user.
- **Local zone (`🔒` local threads + local browser):** Holds your personal memory and browser logins on your own devices. Remote hosts and remote agents can never read or write them; `🔒` threads sync across paired devices sealed under your 12-word phrase.
- **Remote hosts:** Run agents, repos, and tools. Fetches and feature-branch pushes run freely via scoped host credentials; protected-branch mutations (`main`/`master`, tags, PR merges) require an explicit GUI-granted `allow main pushes` (`ship-it`) lease.

## How we make product decisions (two tiers)

To protect the owner's attention:

- **Ask first:** Irreversible bets, trust/security boundaries, adding or deleting major concepts/screens, and tactile visual/interaction feel (prefer a live `Mock` or quick runnable branch over debating feel in prose).
- **Build & veto:** Everything else — minor edge cases, exact echo wording, tie-break rules, and small error states. Builders pick the cleanest default consistent with this doc and list them as 1-line **vetoable calls** when reporting.

## Non-goals

- A feed or inbox to scan top-to-bottom.
- Sidebars, tabs, or fixed chrome around the screen.
- An agent dashboard or `:worksets` directory.
- Channels with shared history, sorting piles, or to-do lists (`:labels` route and filter without channel feeds).
- Settings screens.
- Multi-user features, accounts, or sharing.
- A separate stripped-down phone app.

## Later (`todo`)

- **Phone build** (2026-11-29): No phone build today; when it returns, it is the same window with one-thumb ergonomics and all flows reachable.
- **Trusted local on-device LLM agents** (2026-11-30): On-device models (zero cloud/host egress) that can join `🔒` local threads and help drive the local browser.

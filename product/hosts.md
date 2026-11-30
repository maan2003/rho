# hosts

A **host** is a machine where agents, repos, and standing swarms live — either an always-on remote server or the laptop itself. The window attaches to one or more hosts and pools their threads and `:labels` together. Hosts do not trust each other; your verdicts, `🔒` local threads, and bookmarks pass through them **sealed**, so no host or agent can read them.

## Host states

- **`online`** — silent in the Top-Right Global Status Bar.
- **`connecting` / `away`** — normal everyday offline state; noted calmly in `quiet` in the Top-Right Global Status Bar (`lab away`), never repeated inside Desk and never flashing red ticking counters. Turns red only if the screen currently open (or an action you just ran) requires that `away` host. Background reconnect retries automatically (up to 10s backoff).
- **`needs you`** — waiting for a security key touch, device enrollment, or refused trust; shown in red in the Top-Right Global Status Bar and `list hosts`.

## Local cache & waking from sleep

Each device caches attached hosts' threads, waiting cards, and known runtimes locally (hosts remain source of truth for writes).
- **Offline:** cached waiting cards stay visible on Desk (never flashing a false `0 wait` while hosts connect) and answerable (`done`/`skip` work locally; replies and new starts queue until reconnect), and threads show `<host> away` instead of `working`.
- **On wake:** after `10 min` away, Desk is on screen; queued starts/replies flush automatically (refused replies return their card with `write reply again`; refused starts leave a `failed` stop on the placeholder thread so replying retries); overnight backlog never blasts chimes on wake.

## Attaching & managing hosts

- **Trust modes:** same-user local machine (no key needed), SSH login, or hardware security key (asked once per window start; twice on first enroll). Same machine attached twice under two names stays attached once under the first name. Local-machine hosts show no `Desktop`.
- **Commands:**
  - `attach host` (or opening a one-time `rho://` pairing link) → asks `name this host:` and remembers it across restarts; if untrusted, enters `needs you` with the enrollment command.
  - `detach host` → removes host's screens (drafts and unsent messages stay).
  - `list hosts` → shows each host's state and latest drop reason; picking an `away`/`needs you` host reconnects or copies its enroll command.
  - `list gccp agents` / `approve gccp agent` / `remove gccp agent` → manage external-harness (`GCCP`) agents on a host.

## Devices & sealed pairing (`12-word phrase`)

Every attached host mirrors your sealed ledger so no single host is special.
- **First launch on a new device** (before any host is attached): rho asks once — **existing user** (`secret phrase:` with BIP39 word completion) or **new user** (generate a fresh 12-word phrase), with `escape` to stay unpaired locally. If entered before any host answers, the phrase stays unverified (writing no sealed records) until the first host ledger confirms it so a typo never splits your ledger.
- **Unpaired device:** shows a quiet status note that verdicts stay local; `pair device` later merges pre-pairing verdicts and `🔒` local threads into the sealed ledger.
- **Management:** `show secret phrase`, `list devices`, and `revoke device` (drops trust on attached hosts and re-seals if needed) in `Commands`.

## Decided & rejected

- **Decided (2026-11-30):** Explicit first-launch pairing prompt; calm `away` vs red `needs you` host states; local caching with offline queue; unified failed-start retry on placeholder thread.
- **Rejected:** Guessing "first device ever" from an empty host and popping an unsolicited phrase prompt; red ticking offline counters across every screen; `write thread again` command.

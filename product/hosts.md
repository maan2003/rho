# hosts

A host is a machine where agents live and work: an always-on server, or the laptop itself. The window attaches to one or more hosts and shows their threads and `:labels` together. A host also carries what the user says about cards, their `🔒` local private threads, and their bookmarks between the user's paired devices, each a `Device`, sealed so no remote host can read them; see `deal.Verdict`.

## bet Agents live on hosts, and the window attaches to many
instead of: one server, or everything on the laptop.
serves: Keep the work moving.
because: agents must run when the laptop is shut, and the user has more than one machine; the window reaches each host over the network, and hosts do not trust each other.
costs: a host can be away, and the user must attach each host on each device.

## bet The user's own state lives on their devices, sealed
instead of: the host keeping what the user said about each card, their notes, and their bookmarks.
serves: Know what wants them, and where they were.
because: a host runs code the user did not write, and an agent on it must never read what the user decided or wrote for themselves; the hosts carry bytes they cannot open.
costs: two devices agree only when both hold the user's secret phrase.

## bet The window holds the secrets
instead of: a host holding the user's browser session or unrestricted push rights to protected branches.
serves: Reach anything.
because: the window is the user's own device. Remote host agents never see the user's browser session or `🔒` local private threads. Fetches and feature-branch pushes run freely via scoped host credentials (`octo`), while pushes to `main` / `master` require an active GUI-granted `allow main pushes` (`ship-it`) lease on that thread/repository.
costs: an agent pushing `main` waits for the user to run `allow main pushes` (`ship-it`).
todo:
- trusted local device agents (on-device local LLMs with zero cloud/host egress) that may join `🔒` local threads and help control the user's local browser · 2026-11-30 · parked until local LLM agent runtime is designed

## journey A new machine
goal: the user can put their first idea to work within minutes on a new machine.
starts when: the user opens rho for the first time on a new laptop, or sets up a new host.
steps:
1. on first launch of a new device, rho asks once whether the user is new (`new`, held pending until a host answers) or existing (enter their 12-word phrase), `Pair this device`
2. the user attaches the host, `Attach a host`; with `new` held, its empty ledger makes the phrase, and the status line asks the user to write it down with `show secret phrase`
3. the user starts their first thread (`i` on `desk.Desk`, `space n`, or `alt-n`), `chat.Start a thread`
done when: the user's first thread is at work within minutes, with verdicts/local threads/bookmarks synced.
day: Turn ideas into work.

## journey The window wakes
goal: the user wakes their laptop in the morning or after offline travel and picks up cleanly with zero false alarms and nothing lost.
starts when: the laptop wakes from sleep or regains network after time away.
steps:
1. after more than ten minutes away, `desk.Desk` is on screen (`desk.a cold return opens the desk`) showing locally cached waiting rows (counted from cache — never flashing a false `0 wait` while hosts connect) while `lab connecting` or `lab away` stays calmly in `quiet` in the Top-Right Global Status Bar — never red ticking counters across screens
2. queued offline thread starts and replies flush cleanly to hosts as they reconnect (any refused reply returns its card; any refused offline start keeps its words as the thread's opening, marked `failed · <reason>`, for `enter` to correct and send again)
3. overnight backlog does not blast chimes on wake (only live `< 1h` threads and due reminders chime)
4. any host that actually needs the user's hand (`needs you · <reason>` — a missed security key touch, enrollment, a refused login, or a host speaking another rho version) surfaces clearly with its reason, in red in the Top-Right Global Status Bar and as a `needs you` card that deals, and attached `agents.Terminal`s and `agents.Desktop`s reconnect by themselves; the user clears what waits, `deal.Clear what waits`
done when: hosts are reconnected or calmly noted as `away`, queued sends are delivered, and the user is dealing cleanly.
day: Know what wants them, and where they were.

## concept Host
purpose: be a place where the user's agents, repositories, and standing actors run, which the window can reach from any of the user's devices.
principle: the user attaches the server as `lab`; its threads, its labels (`:rho` bound to a repository or directory, `:roboman` bound to a standing swarm, plain tags — each made by an earlier `:repo` start, by `create label` or `tag thread`, or carried over from the host's own setup), and its standing actors are immediately available in `window.Places` and inline `:token` completion; when the host is away, the Top-Right Global Status Bar notes `lab away` calmly while locally cached threads and waiting cards remain readable and answerable.
sees: its name, which the user chose (used with `:host <name>` when routing explicitly across multiple attached hosts); one unified state: `online`, `connecting`, `away` (normal everyday offline/reconnecting state — calm `quiet` tone with no ticking red counter on every screen, turning red only when the current screen or an attempted action needs that host), or `needs you · <reason>` with the real reason (`needs a touch of your security key`, device enrollment, `refused the ssh login: …`, `refused this device over ssh: …`, `did not trust this device after ssh`, `did not trust this window`, or `speaks rho/ui/72 · this window speaks rho/ui/74`); a `needs you` host never falls back to a calm `away` and is not counted as away. A host speaking another rho version is dialled again every five minutes; every other refusal waits for the user. A host that stopped answering reads `away · not answering`. A host in `needs you` is also one `deal.Card` of its own, a `needs you` row on `desk.Desk`, named by the host and its reason (`lab needs a touch of your security key`, `lab does not trust this device yet`, `lab speaks rho/ui/72 · this window speaks rho/ui/74`); dealing it does what picking the host in `list hosts` does, dialing it again (`lab: dialing again`, so a missed touch is asked once more) or copying its enrollment command (`copied: rho iroh approve … · run it on lab`). A host that came back from a restart without the turns its agents were in is one `needs you` card too, `lab restarted · 3 turns interrupted` (`agents.Agent`).
has:
- many `chat.Thread`
- many `agents.Agent` (including standing actors/swarms and per-thread workers)
does:
- attach host, by opening a pairing link the host prints (which starts `rho://`), or from `window.Commands`: from a link, ask `name this host:` and attach the host under that name; from `window.Commands`, ask for a name and the way to reach the host, on one line, and show the form the line takes
- detach host, from `window.Commands`: ask `detach host:`, listing the hosts with their state, and detach the one chosen, which `enter` takes from the list; the echo line reads `detached: rho`; its threads, agents, and their screens go from the window, and its messages come back from the host when it is attached again; drafts and unsent messages stay
- list hosts, from `window.Commands`: lists each attached host with its state and the reason it last dropped, kept while it reconnects (`rho · online`, `lab · away · not answering`, `lab · needs you · enroll`); picking a host that needs enrollment copies its enrollment command, and picking a refused or silent host dials it again at once (`lab: dialing again`), even one that shows `online` but has gone silent
- list gccp agents / approve gccp agent / remove gccp agent, from `window.Commands` anywhere: list, approve, or remove external-harness (`GCCP`) agents on an attached host (prompting for host when more than one is attached)

## rule each device caches attached host state
when a host is attached, then the device keeps a local copy of that host's threads, waiting cards, and known runtimes (the host remains the source of truth for writes). While the host is `away`, its waiting cards stay visible and answerable on `desk.Desk` (`done` works locally on the device; replies and ideas queue until reconnect), and its threads show `<host> away` instead of `working`.

A host is reached in one of three ways:
- on this machine, where being the same user on the same machine is the trust
- over the network through the user's own ssh login: each time the window connects, it logs in to the host and tells it to trust this window for that connection; a login that would stop to ask for anything, or that does not answer in time, fails and shows the host as `needs you` with ssh's reason
- over the network, with the user's security key: the window's identity comes from the key, so the host trusts the key and not a file on the device; a declined or missed touch is not asked again on its own; the host shows `needs you` until the user retries from `list hosts`

The trust zone (`🔒` local threads, verdicts, bookmarks, the browser's logins, and the window's key) is held against hosts reached over the network. A host on this machine whose agents run unsandboxed as the user's own login shares the user's local files, and its agents can read what this device keeps; the window still never sends it `🔒` threads.

The hosts attached when the window last ran are attached again when it starts. The same machine attached twice under two names is attached once, under the first name.

A pairing link saves typing where the host is. It works once, to make the host trust this device; after that the device's security key is enough. Nothing attaches until the user names the host. Opening a link while the window runs hands the link to that window, and the prompt opens there.

A host on this machine shows no agent's desktop; see `agents.Desktop`.

## concept Device
purpose: make each laptop the user works on hold the same verdicts, `🔒` local threads, and bookmarks as the others, without any host being able to read them.
principle: on first launch on a second laptop, the user chooses existing user and types their twelve-word secret phrase once; the cards they put away on the first laptop are away here too, and their `🔒` local threads and bookmarks are here. If a device is lost, they revoke it from another device.
sees: until it is paired, the status line saying that its verdicts stay on this device (also while a `new` phrase waits for the first host to answer); once a pending `new` phrase is made, `secret phrase made · write it down with show secret phrase` in its place until the user has seen the phrase.
does:
- list devices, from `window.Commands`: list devices trusted by attached hosts, one row per device across hosts, `<name> · this device · lab, reef · since 2026-11-02 · <8-character key>` (a device's name is its machine's name and system, such as `kestrel · linux`, or `unnamed device`)
- revoke device, from `window.Commands`: revoke a lost or retired device so every attached host stops trusting its key; the echo reads `revoked: <name> · lab, reef no longer trust it · it keeps what it synced and your secret phrase`, adding `· revoke it again once kelp answers` for a host that could not be told

A device is paired once it holds the user's secret phrase; see `Pair this device`. Every attached host mirrors the sealed ledger so no single host is special.

## flow Pair this device
runs: 1 a quarter
day: Know what wants them, and where they were.
when: the user launches rho for the first time on a new device, or pairs an unpaired device later
want: explicitly establish whether this is a new identity or an existing one holding their secret phrase — without rho ever guessing from an empty host
so that: the user's verdicts, `🔒` local threads, and bookmarks stay in sync across devices and never accidentally split into two phrases
steps:
1. on **first launch of the GUI** on a new device, rho asks once, `secret phrase · or new if this is your first device:` (with word completion), with `escape` as the explicit choice to stay unpaired on this device only. Typing the phrase pairs as an existing user. Typing `new` makes a fresh twelve-word phrase to write down once an attached host's ledger has answered that it holds nothing: with a host that has answered empty, the phrase shows at once, and with one that holds sealed records the prompt reopens as `secret phrase (your other devices hold a phrase already: type it):`. Before any host has answered, as on a first launch before the user attaches one, `new` is held pending, as a typed phrase is, even across a restart, echoing `new secret phrase · it is made when the first host answers`, so step 1 never waits on step 2. When the first host answers empty, the phrase is made with no prompt opening on its own, and the status line reads `secret phrase made · write it down with show secret phrase` in `design.attention` until the user runs `show secret phrase`, whose first prompt reads `write down your secret phrase · it pairs your other devices · enter:` with the twelve words as a row. When that host holds what the user's other devices wrote, nothing is made: the status line reads `your other devices hold a phrase · pair device` in `design.attention`, and the device asks the first-launch question again at its next launch
2. on an unpaired device, the status line reads `verdicts stay on this device until it is paired`, in muted text; the user can pair later via `pair device` in `window.Commands` (which merges any local verdicts and `🔒` local threads made before pairing into the sealed ledger). On a device whose phrase opens nothing the user's other devices wrote, `pair device` asks `your other devices' phrase · this device's own gives way:`, so a wrong first choice is not final
3. a word that is not a BIP39 phrase word, a wrong count, or a checksum mismatch reopens the prompt with the reason and keeps the text, and a phrase that opens nothing on attached hosts reopens it as `secret phrase (it does not open what your other devices wrote):`; if entered on first launch before any host is attached, the device keeps the phrase unverified (writing no sealed records) until the first host ledger answers so a typo never splits the ledger
4. the echo line reads `paired: this device holds what your other devices said and wrote`, and the notice goes
system: asks explicitly on first GUI launch instead of guessing from an empty host or interrupting an open draft; mirrors the sealed ledger across every attached host; keeps no word of the phrase in prompt history.
user: choosing new vs existing user, keeping the phrase, and typing it once per device.
cases: a new laptop whose first attached host is also brand-new (never invents a second phrase by mistake); typing `new` before any host is attached (held pending, then the phrase made when the first host answers empty, or `your other devices hold a phrase · pair device` when that host holds sealed records); re-pairing a device whose phrase opens nothing the others wrote; a user who stays unpaired and pairs later (pre-pairing verdicts merge); `show secret phrase` from `window.Commands` on any paired device; revoking a lost laptop via `revoke device`.
rejected:
- guessing "first device ever" when the first attached host holds nothing and popping an unsolicited phrase prompt · 2026-11-26 · split the user's ledger when attaching a brand-new host on a second laptop, and stole keypresses mid-idea

## flow Attach a host
runs: 1 a month
day: Keep the work moving.
when: the user sets up a new device, or has a new host
want: have the window reach the host and show its threads, labels, and standing actors
so that: the user can work with the agents on it from this device
steps:
1. the user gets a pairing link on the host and opens it on the device, as `Host.attach host`
   - or the user opens `window.Commands`, chooses `attach host`, and types the name and the way to reach the host
2. the user answers `name this host:` with a short name
3. the user touches the security key when the desktop asks for it; the first time on a device it asks twice
4. the host's threads, labels, and actors are available in `window.Places` and inline `:token` completion
   - if the host does not trust this device yet, the host enters `needs you` state with the enrollment command and code; the user runs that command on the host, and the window connects within half a minute
system: remembers the host for the next start, reconnects quietly by itself, and asks for the security key only once each time the window starts.
user: the name, the touch of the key, and, without a link, the command on the host.
cases: a host on this machine, which needs no key

## flow Know my hosts are reachable
runs: 1 a week
day: Keep the work moving.
when: the user wants details on an `away` host or sees a host in `needs you` state
want: check each host's status and reconnect or enroll if needed
so that: the user stays aware of host reachability without noisy red alarms for normal offline hosts
steps:
1. any `away` or `connecting` host appears calmly in `quiet` in the Top-Right Global Status Bar (never repeated inside Desk); any host in `needs you` state (a missed key touch, enrollment, a refused login, another rho version) or an `away` host needed by the current screen shows in red in the Top-Right Global Status Bar, and a `needs you` host is also a card that deals (`Host`)
2. for full details and reasons, the user runs `list hosts` in `window.Commands`; each row shows host name, state, and drop reason, and picking it reconnects or copies its enrollment command
system: notices a remote host that went silent: after about seven seconds without an answer it reads `away · not answering`, and at about twelve seconds the window drops the connection and dials again; it reconnects quietly by itself in the background (waiting up to ten seconds between tries), and keeps the latest drop reason on the host's `list hosts` row.
user: nothing for an `away` host; key touch or enrollment only for `needs you`.

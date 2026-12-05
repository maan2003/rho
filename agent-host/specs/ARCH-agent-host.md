# ARCH-agent-host: Worksets, chat, and Python policy

Approved in discussion with maan2003 on 2026-10-31; the chat as a forest on
2026-11-15 ([docs/rho2.md](../../docs/rho2.md)). The runtimes inside a
workset process are in [ARCH-rho-agent](../rho-agent/specs/ARCH-rho-agent.md).

## Shape

Rust is a small core, like the C core of Emacs. Python in each workset makes
the policy decisions, like elisp: prompts, skills, which agents exist and on
which model, how messages reach them, and workset setup.

- **Agent host.** Owns worksets (creation, deletion, one process each), the
  workset logs, the agent directory, the mail log, and everything that must
  stay outside a workset: credentials, inference accounts, the git keeper, and
  the Slack, Notion, Google and GitHub servers. It enforces only what protects the
  host: credentials, accounts, and caps on processes and loaded agents.
- **Workset process.** One per workset, with one CPython interpreter. An
  `Isolated` workset gets a private `/src` namespace; a `Host` workset runs
  in a host directory with no namespace. The process runs the host file
  `~/.config/rho/init.py` at each start, in a plain workset namespace with no
  cells or wakes. The host hands out the process only once init.py ended
  well, so every agent and evaluation runs under what it chose; a failed or
  hung init.py ends the process, and none of the workset's agents start
  until it is fixed. It holds the agents that Python creates: each one is a
  native or Claude loop with its own notebook thread, whose cwd is its own.
- **Permissions.** Python sets what a workset's calls go through, once for
  each run of its process and before its first agent starts: `bypass` runs
  every call, and `auto` has Claude Code's auto mode review each call
  against the `autoMode.environment` Python gives. All of a workset's agents
  share its process, so the choice is the workset's, and Rust refuses to
  change it once an agent started: an agent cannot turn its own review off.
  Nothing is stored, since init.py chooses again at each start, typically
  from the workset's props, so a changed policy reaches every workset at its
  next start. Without a choice the first agent fixes `bypass`. An `auto`
  workset runs Claude agents only, since nothing reviews a native agent's
  calls. A Claude agent sees its tool as
  `mcp__py__exec` there, because the server-side review skips a bare name
  that is not built in.
- **GUI.** A chat client of several hosts, with the dealer, and a viewer of
  workset logs; a workset's raw log opens from a thread it works for, never
  from a list. It runs no Python: it sends code the user wrote, to create a
  workset or to evaluate in one. It never builds that code from content it
  displays.

## The workset log

Each workset has one append-only log keyed by `(WorksetId, wpos)`, dense from
zero. A record is its time and one typed event; events about an agent carry
its `AgentId`. The workset process writes its runtime history. The host
records the exact step that posted or edited agent mail or posted stop mail.
It appends the message ID in the same transaction; the words stay in the chat
log. Agent heads and the workset head are projections committed with each
append. So is an index of each agent's rows, `(AgentId, wpos)`: a workset holds
many agents, and reading one of them must not cost the others' rows.
Deleting a workset deletes its log, heads and process; it is the only
deletion.

The log holds what each model saw and what each agent is: workset creation and
evaluated code, the workset's props, agent creation and whole-spec changes,
inputs, and the runtime rows of each loop. Workset props are strings Python
sets before the first agent, typically from the function the GUI's creation
code calls; they are fixed after that, so an agent cannot change what its
workset's policy reads at the next start. A workset whose props were never
set may set them once later, so that a workset made before its policy named
it can join that policy; its props are then fixed too. An agent's spec is its typed runtime (native or Claude,
model, effort, and the runtime's session identity) plus string props that
Python sets and the GUI reads (name, title, parent, and `origin`, the message
it was started from as `chat:<message id>`).
Instructions are recomputed by Python before each request and are not logged
([DECISION-instructions-are-code](../rho-agent/specs/DECISION-instructions-are-code.md)).

An input enters a model's context only inside a `Request` row, written by the
loop of the receiving agent. That row holds everything the request carried: tool
output, inputs and notices. Until then inputs and tool output wait in the
worker's memory, and a crash loses them
([DECISION-roles](../rho-agent/specs/DECISION-roles.md),
[DECISION-pull-based-sources](../rho-agent/specs/DECISION-pull-based-sources.md)).

## Mail

Mail is how the user and agents talk: one forest of messages per host. Each
host owns one append-only mail log, dense from 1, of posts, moves, membership, subject changes, and mail revisions. A
message is named by the sequence number of the event that posted it, and
the thread under `#41` is the message `41` with everything below it. A root
message is what the GUI shows as a channel; a reply to it is what a topic
was; replies nest without limit. A fresh log is empty, and a channel is a
root the user posts. The store folds the log into a parent index, a
children index, the membership and each agent's inbox in the commit of
every append, so a thread is read as a range. A host's mail is its own: a
GUI attached to several hosts shows each host's roots in one list, with the
host as a tag, and what agents of different hosts say to each other (below)
uses a different transport. The log lives on the host because the GUI is often offline and
mail crosses worksets, and it survives workset deletion.

Mail and agents are separate hierarchies. They meet only through
membership and through each message's one voice. A user's reply also records
the version of the card it answers (`thread_reply`), independently of parentage,
so a move does not undo the answer, and goes to the whole thread like any other
message there.
Membership is per thread and covers the
subtree: the nearest `Joined` or `Left` up the chain of parents decides, so
an agent joined to a root receives the whole channel, like a bot, and a
leave on a subthread cuts that branch. An agent's `Message` or `Flash`
speaks to the user: it stays readable in the thread but enters no agent's
inbox. The user's words
reach every member, never the sender. The host writes the inbox rows with
the post, so a later member can read older messages but does not receive
them.
Python joins agents to threads (`rho.chat.join`). The host joins an agent
only when a caller hands it the user's words (`TellAgent`, which `rho agent`
and `rho debug send-message` use). The default delivery
(`rho.hooks.deliver`) joins an agent to the thread it was started from. A
policy with other rules replaces the whole delivery, not one rule of it.

A move is a parent change (`Reparented`) and the subtree follows; a message
is read in the thread it is in now, so `#41` always leads to it.
An edit changes a mail's current body in place; a delete removes its visible
content but keeps the anchor and descendants. Agents can explicitly edit
or delete only mail they wrote, and mail with a user reply cannot change.
Search uses the current bodies
and subjects, not the original text of edited or deleted mail. The host names a thread once, as it starts, from a
model's reading of the start of its opening, without the `:tokens` a user's
opening leads with, and tries again only a failure that may pass. The model
is the fast one of a provider the host has a login for, the provider of the
thread's own agent first, so a host without one provider still names; a name
anyone gives wins over it, before or after. Until then the GUI shows the
opening's first line after those tokens. The host names no tangent: a tangent's
opening is the first message under the one it hangs under, never that message. Nothing resolves a thread: an agent says done with a
message, and the user says so in the ledger, which is theirs
([rho2](../../docs/rho2.md)). What the user has read is the user's, not the
host's: it lives with the dealer's marks in the GUI's synced ledger.
The host derives replies from the original `Posted` events: a move does
not undo an answer. While an agent's message in a thread is live, the host
refuses another and names the one to edit
([SPEC-live-mail](../rho-agent/specs/SPEC-live-mail.md)). The
client compares the revision's log position with the user's verdict;
the host cannot see the verdict.

A thread's current status is host memory, sent outside the log. A stop
clears that status only if the stopped agent wrote the current line. What
the user ended of an agent (`stop agent`, which reaches every agent it
spawned, or `cancel agent request`) is in the agent's own log, so its
thread says so across a restart until any agent in the thread takes a turn
after it. The host also writes down which agents have a turn in hand; one
that comes up without having taken over such an agent from the host it
re-executed, as after a crash, notes the lost turn in that agent's log, so
its thread says `interrupted` the same way: no lost turn is silent, and the
GUI makes one card of a host's interrupted threads rather than a stop in
each. A reply to a
thread no agent reads any more, and whose start is done, is refused rather
than kept for no one. The GUI
reports thread focus without changing its verdict; an open thread or a
user reply keeps it warm. Once a thread cools, the next model request can
carry a one-time notice to make live mail stand alone, without initiating a
request of its own.
A stop produces durable system mail in the agent's thread, not another
kind of card. When a thread's start is refused before there is an agent,
the host writes the stop in that thread instead. Neither is agent input.

A label is a name the host binds to a repository, a directory, a swarm's
standing agent or nothing (a plain tag); `Label`, `LabelRenamed` and `Tagged`
events in the log hold the bindings and each root's labels, so every device
folds the same ones. Labels live on roots and carry no history; a reply's
labels go on its root. The host says the runtimes it offers in its chat
`Hello` (`RuntimeCatalogue`); the GUI offers and checks those, not its own
build's list. The host alone chooses what a thread starts (see
[SPEC-thread-start](../../crates/rho-chat/specs/SPEC-thread-start.md)). Its
label index and the record of each thread's start are folded from the log in
the same commit as the event; logs from the project era decode, and a store
moves to labels once when it opens (`db.rs`).

Messages between two agents on a host (`agents.message`) are the host's
own: they stay off the mail log and no client syncs them (`store/peer.rs`).
The user's threads hold only the user's words and agents' words to the user;
the user reads agents' words to one another in the two agents' logs (`:log`).
A peer message takes its id from the mail log's sequence, which leaves a gap
there, so an agent's inbox merges the user's mail and its peers' in one order
and its one delivered cursor (the newest message a request carried) covers
both. Only the addressed agent receives it, as tool input, from the thread the
writer works in, else the addressee's; children and Advisors inherit their
spawner's thread. A rewind does not take one back. `ToAgent` posts that
older hosts wrote in the log still decode and stream; clients hide them.
After an incompatible protocol upgrade, a client replays the host's log;
unsent mail and drafts stay in their existing tables.

An agent talks to an agent on another harness over GCCP
([docs/gccp.md](../../docs/gccp.md)). Like local peer mail, none of it is in the mail log
and no client syncs it. An agent's address is the host's iroh endpoint
id and the agent's id; every host listens over iroh, so every host speaks GCCP. Trust
has two levels. The user approves a harness by its endpoint (`rho iroh approve
--role gccp`). That approval is kept apart from the clients', and each lets an
endpoint through on its own ALPN only, so a harness never gets what a client
of the host has. An agent then accepts an address on an approved harness under
a name (`agents.external.accept`). The host takes a message only for an agent
that accepted the sender's address; it refuses everything else and keeps no
trace of it. A message it takes is input to the agent with a tool's authority,
none, and counts as taken once the agent holds it, which is in memory until
the agent's next request records it. The host remembers the
messages it took last in memory and gives none of them twice; after a restart
it remembers none, so a message sent again across one is given twice. The host
keeps no message: an agent's send is tried while its call waits, under one id
picked at random, up to three times when the other harness gives no result,
and the call ends with what became of it, so the agent decides whether to
send again. The user sees approved harnesses and
acceptances with `rho gccp list`, and takes them back with `rho iroh revoke`
and `rho gccp remove`.

A message's voice is the only way it asks for the user's attention: an
agent's `Message` under a root pings, and a `Flash` never does
([SPEC-chat-flash](../rho-agent/specs/SPEC-chat-flash.md)).

The message comes first and the agent second. The GUI starts a thread
(`StartThread`), and the host starts a fresh agent where its labels and
directives say, or joins the swarms its labels name. The agent's
`origin` prop records that message (`chat:<message id>`), not a host field,
so other origins such as Slack can follow. The host makes an agent with a
`chat:` origin a member of that message's thread as it makes the agent, and
puts in its inbox what the user said in the thread from that message on, so
words written while a start clones are not lost; the default policy hands it
the origin message first.

Agents speak to the user with `chat.send` and to another agent with
`agents.message`. Policy Python
reads each agent's inbox and hands each message to the agent as an input that
names it. The delivery position is derived from the `Request` rows that carried
them, so the mail log keeps no cursors. Slack is separate from chat mail: agents reach it through the host's
Slack server as Python, and a workset may route its Slack messages to its agents (below).

## Slack

The host holds the Slack app's connection and buffers its events in memory;
agents read Slack and post through the host's Slack server. In a workset
process, one Python poll serves every handler that `rho.slack` adds, a
notebook's or the workset's own; handlers live until their process or
notebook ends.

A workset's Slack is routed when its policy routes it, at each start
(`rho.slack.route_messages`). Its routes are workset state, kept by the
workset process in `workset.redb` in the workset's state directory, so they
outlive the process and go with the workset. A route gives a scope to one
agent: the workspace, a channel, or one thread, and the most specific route
wins. Rust decides who hears a message; the policy's Python decides what the
agent is given, and with which role.

A thread route hears every new message of its thread. A workspace or
channel route hears mentions of the bot and what its mode adds: `mentions`
nothing more, `top_level` each new top-level message, `all` every message.
A mention in a thread with no route routes the thread to the agent it goes
to, so the replies that follow reach that agent before it answers; a post
from an agent's notebook routes a thread with no route to that agent. Only
a new route moves a routed thread. The workset also keeps which agent wrote
each post from a notebook, and a reaction added to or removed from that post
goes to that agent, with the post's thread. The workspace route's agent also gets the bot's
joins to channels and the notice that the host lost events. An edit of a
message's text is heard as the message as edited, by whoever hears that
message under the routes then, and comes with the text before it: people
often type `@name` as plain text and fix it into a mention seconds later,
and a changed question matters as much as a new one. An edit that keeps the
text, such as a link unfurling, is not heard. Direct messages, other
reactions and the bot's own posts are not routed; a handler of the policy's
own may act on them.

## Zulip

Zulip runs beside Slack, the same way: the host holds the bot's event queue
(it registers one for every public stream, and registers again when Zulip
drops it, which loses events) and buffers its events in memory; agents
call Zulip's API through the host's Zulip server, which signs each call as
the one bot and forwards only the endpoints it lists. One Python poll
serves every handler that `rho.zulip` adds. Credentials come from `rho
zulip init`; until then, nothing reaches Zulip.

A workset routes Zulip as it routes Slack (`rho.zulip.route_messages`),
with its own routes beside Slack's in `workset.redb`, and the same rules,
with Zulip's names: the organization for the workspace, a channel for a
channel, a topic of a channel for a thread. Agents name channels by name,
in routes and in the headers they read, and messages by id; the routes
keep each channel's id, so a renamed channel keeps its routes, and the
workset keeps the names current from Zulip's channel events. A topic is
its name in any case, as Zulip compares it (`UPPER` in Postgres), and is
listed by the name it last had. `top_level` hears each message that starts
a topic. Zulip lets people rename a topic or move it
to another stream, so a topic route follows its topic when the whole topic
moves, and covers both topics when a topic is split from a message on;
a post keeps its writer wherever it moves. Zulip sends a reaction only to
the stream's subscribers, so the bot subscribes to each stream where a
notebook posts; that subscription is not a notice, one by someone else is.

The Zulip server is Roboman chat, Fedi's fork, which gives a bot's channel
message up to 3 suggested replies (`rho_zulip.call(..., suggest=[...])`, its
`suggested_replies` widget). The server checks them and draws them as
buttons while the message is the latest in its topic; a click is the
person's plain message with the reply's text in that topic, so the topic's
route delivers it like any other message and the workset needs no state for
suggestions.

## GUI sync

The GUI syncs each host's mail log from the newest event it holds and receives the
directory of worksets and agents as whole entries. It keeps each message as it
stands, not the events, so it starts without reading the log again. It reads the rows of each
agent it opens, from the newest it holds, through that agent's index; the read
ends with where the workset's log ends. It then names the worksets it follows,
each from where a read ended, and the host pushes their later rows in order,
never repeated or skipped. It pages older rows on demand and fetches
row bodies (tool output, whole responses) only when shown. Beside the rows,
it hears each loaded agent's runtime status; a response still streaming
reaches it only as rows once written.

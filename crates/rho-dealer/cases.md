# The dealer's cases

What `rank` must make of a history. Each row is a scenario test in
`src/rank/tests.rs` under its name (`a1_…`, `z4_…`); the rules that hold
for every history are proptests there too. The constants the numbers come
from are in `src/curve.rs`.

The deal ranks every card by priority, highest first. Pinging mail and
stops wait until answered, rising half a unit an hour from a head start,
so the longest wait comes to the top and none starves. A live card, in a
thread the user wrote in within the hour or within the hour a snooze on
it ended, deals ahead of every other, the newest first, and only a
live card chimes as it arrives: `space-j` after a chime deals what
chimed. Next comes a thread whose draft the user began, so they finish
it. A skip is a done that lasts a while. The user answers waiting
mail with a reply or verdict; either reads the whole thread through the
newest mail in view.

## Threads

Agents and the user talk in mail: each host holds a forest of messages,
and the thread under a message is every reply below it. A message goes to
a thread, not to a person, and draws the user only by pinging them.
Each thread is a node; an agent is never a card. What the mail claims for
each of its cases is the mail's own, in `rho-chat/src/cards.rs`, tested
there. The rows below are what the dealer makes of a source shaped like
it, with a stand-in thread that asks and answers.

A card is titled by the thread's subject and carries the thread's labels.

| # | History and facts | Card |
|---|---|---|
| A1 | Unseen pinging mail | `waits`, rises |
| A2 | A result that pings | `waits` just like a question, stays until answered |
| A3 | An unseen flash | no card; it does not hide pinging mail |
| A4 | An agent's words to another agent | nothing, and it hides nothing |
| A5 | Several unseen pings | one card, waiting from the oldest |
| A6 | Seen | nothing until newer pinging mail |
| A7 | The user wrote in the thread within the hour | live for that hour: it deals ahead of every card that is not, newest answer first, and chimes as each answer arrives; after the hour it waits like any other |
| A8 | An older device said done through a message before the ping | the ping still deals |
| A15 | Done | the thread is read through its newest mail in view: every ping in it goes, and only a newer ping or edit deals it again; undo brings the card back as it was |
| A16 | A reply, logged or still queued on this device | the thread is read through the newest mail in view when it was sent; mail after that deals |
| A10 | Another agent's words in the thread to the thread's agent | context, never unread; the thread deals by messages to the user |
| A11 | An agent made by another agent | deals only by its messages to the user, like any other |
| A12 | Its agents' runtimes running, waiting, idle, stopped on an error, or retrying | changes nothing: the runtime is not mail |
| A13 | The thread muted | nothing |
| A14 | A stop mailed by the system bot: the work failed, or its agent was lost | one card, with the stop’s reason; stays until answered or recovered |
| A18 | The user began something: the thread's Draft holds words they have not sent | its card weighs `DRAFT_BOOST` (half a day of waiting) more, so it deals ahead of an untouched card of the same weight but not of one that has waited much longer, and behind a live one; with nothing unread it is a card all the same, `draft`, from when the words last changed; done puts that away, its words kept, until they change; `space-j` skips and `space s` snoozes it like any other (S1, Z1) |
| A17 | Its agent cannot reach its model, or its Claude account’s allowance is empty | no stop in the thread and no card for it: `stuck` is said quietly; an empty allowance is one `needs you` card per account across every host for every thread it holds up, opening the usage chart; a model that refuses the key or the model, or has not answered for half an hour, is one `needs you` card per provider and cause, opening the threads it holds |

## Snoozes

| # | History and facts | Card |
|---|---|---|
| Z1 | Snoozed | nothing until it ends |
| Z2 | Snooze ends, the node still wants the user | its own card, its wait counting from the snooze's end, live for the hour after: it deals first and chimes once |
| Z3 | Snooze ends, the node wants nothing | nothing |
| Z4 | Snoozed, then the user wrote in the thread and an answer came | the snooze holds until it ends: an explicit snooze is firm |
| Z6 | Snoozed again and again | every snooze is kept; not ranked on yet |
| Z8 | Unsnoozed: a snooze that ends as it is said | no snooze at all: the card is as it was before the snooze, not live, and a reminder is cleared |
| Z7 | Snoozed while it wanted nothing: a reminder | its own card, waiting from when the snooze ends, until done or the user writes in it |
| T6 | Done or muted | takes back the snooze; the mute undone, the snooze holds again |
| Z9 | Snoozed while muted | the snooze replaces the mute: one verdict holds at a time, the last said; undone, the mute holds again |

## Skips

A skip is `space-j` passing over the card in view: a fact in the
ledger, synced sealed like every verdict, that holds the card out of the
deal and the Desk's rows while it still shows what was skipped. The hand
names what it holds out, and the Desk counts it.

| # | History and facts | Card |
|---|---|---|
| S1 | Skipped after reading it (three seconds or more in view) | nothing for 20 minutes; skipped again with the same words, 40, then 60, then 120 at most; then back, waiting as before |
| S2 | Skipped after a glance | nothing for 5 minutes; climbs no step of S1 |
| S3 | A newer message or edit while skipped | back at once; a skip of the new words starts S1 again |
| S4 | The skip undone | back at once, and S1 forgets it |
| S5 | Done after skips | settled; a skip of later words starts S1 again |
| S6 | Opened again while skipped, nothing new | the skip holds, and a skip after it climbs S1 |

## What older builds wrote

Piles and todos went with the rooms (`docs/rho2.md`); their facts stay in
the user's logs and still read. Deadlines went too: their facts still decode
and read as nothing.

| # | History and facts | Card |
|---|---|---|
| P1 | An old pile | done said then, having seen nothing: takes back the snooze before it, and holds nothing back |
| T1 | An old todo | a read: what it saw is handled, it takes nothing back and deals no card of its own |
| T3 | An old deadline, on a thread or a note, late or not | nothing: no card, and the hand never changes for it |

## Local threads

A `🔒` local thread the user wrote is no card. A snooze the user set on
one is a reminder, which the local threads claim (`rho-local`) as an
ordinary wait whose user spoke as it came due; the rows below are what
the dealer makes of a source shaped like it.

| # | History and facts | Card |
|---|---|---|
| N1 | A plain local thread | no card |
| N2 | An old deadline | as T3: nothing |
| N3 | Done or deleted | nothing |
| N4 | A reminder: the local thread snoozed | nothing until it is due, then one card, `waits`, waiting from then (Z1, Z2); snoozed again it waits for the new time; done takes it back for good |
| N5 | A reminder come due | live for the hour after it came due (A7) |

## Every history

| # | Rule |
|---|---|
| X1 | One card per node |
| X6 | Live cards deal first, the newest first; each of the rest highest priority first, a drafted one's boost in it (A18); equal ones by address |
| X3 | The hand changes by itself only at `next_change`: a snooze ending, a skip running out, a card's live hour ending. A card's words say its age as of the clock of the view that shows them (`Card::label_at`), so an age moving on is no change to the hand |
| X4 | "In 1h" is an hour on any clock; "tomorrow" starts at the user's own midnight |
| X5 | Ranking with a warm cache is ranking from scratch |

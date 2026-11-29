# rho

rho is the one window where one person works with many AI agents, their Slack, and their own notes. It hands the user the next thing that wants them, lets them start new work right from a blank desk, and gives them a way to look into the work.

## user

One person, the only user. They run many threads of work at once across repositories and swarms of agents, and they read and answer Slack for their work, using their own account in rho's browser.

The laptop is rho. For eight to ten hours a day, everything they do on the laptop happens in this window. They do not come and go. They are here, and they move between places: a thread, a transcript, a terminal, a desktop, a page in the browser, a note. Between two places, they look at what wants them. Sometimes they rest here too.

They rarely edit code by hand. When they must, they use an editor in a terminal. What rho has no place for yet, they reach through an agent, a terminal, or the browser. Over time, the things they use most become places of their own.

Ideas come to them anywhere, at the laptop or on the go. An idea must become an agent at work in one short step, from either device.

The phone is the same window, smaller, used with one thumb and a bar of buttons along the bottom edge. They use it ten to twenty minutes a day. On a day away, it is all they have, and they keep working from it. They answer what wants them, read, and start new work. The phone is as powerful as the laptop. They never have to say they cannot do something from the phone. What is common is easy there. What is rare may take longer there.

Both devices show the same places and the same hosts. Their verdicts, notes, and bookmarks are the same on both. Unsent drafts stay on the device where they were written.

todo:
- the phone · 2026-11-29 · future work: rho has no phone build today, so the laptop is the only device; the phone above, "either device" and "both devices" here, in `day`, and in the values below describe the phone rho will have again

One place fills the window. Two places side by side is an expert flow, used rarely and on purpose.

While they are in a place, they do not watch the rest. The product keeps it for them: what waits and since when, and what they said about each card. It also keeps their unsent drafts, and where they were on each device.

## day

What the user does in rho, all day, in order of weight. Every flow in a module serves one of these.

1. **Keep the work moving.** Answer what the work asks, check what was done, give it a new direction, and know when it stops.
2. **Turn ideas into work.** An idea becomes an agent at work, in one step, from either device.
3. **Answer the world.** Slack, and later email and the rest. Read, reply, done.
4. **Reach anything.** A terminal, a desktop, a page in the browser, a file, for what has no place of its own yet.
5. **Keep their own memory.** Rare. A private corner for reminders and for things no agent may know, in their words only, and almost never about the work in the repositories.

Under all five, all day, on both devices: **know what wants them, and where they were.**

## value Personal software, built for the long run
rho has one user, so it can make unusual choices that take longer to learn when they are better for that one person over months of daily use.
test: Is this choice better for the user after a month of daily use, even if it costs more on the first day?

## value rho remembers, so the user does not
Anything the user would have to hold in their head between two places, rho holds for them, exactly and on every device. That is what waits and since when, what they said and chose, where they were, and what each agent is doing. The defaults are decided once, in the product, from how its one user works. Nothing adapts on its own.
test: Is there anything the user must remember between two places that the product could keep for them? Does this change ever make that memory wrong, or lose it?

## value One place, in focus
The user works in one place for an hour at a time, on one of many threads of work. Every extra thing on the screen costs them attention, and anything that pulls at them from outside the place breaks their work. A single gentle chime for active work or a due reminder is the only pull allowed.
test: Does every thing on this screen help with the step the user is on, and can they stay in this place for an hour without the rest of the world pulling at them?

## value Rare power, neatly tucked away
Advanced functions stay reachable, but out of sight, because they are rare. The common flow stays short and smooth.
test: Can the user reach the rare function by name, without it adding a step or a thing on screen to the common flow?

## value The system does what it can
Every screen and every flow is judged from the user's side: is there something the system could do for them here? On the phone, every step is a thumb's work, so the question is asked twice.
test: Is there a step in this flow that the system could do or decide on its own instead of the user?

## value An editor, not an app
Every editor screen is text the user moves through with the same keys: the same selections, motions, search, and Helix modes everywhere, select then act. A prompt panel asks, the echo line answers in the Top-Right Global Status Bar, and there are no dialogs or separate places with their own controls. The same keys reach a terminal, a desktop, and a page in the browser.
test: Does the new screen work with the same keys, motions, and search as every other screen, without a dialog?

## value Notes are the user's own
A note holds only what the user typed. No agent reads it, and the machine never writes or changes its text.
test: After this change, is every word of every note still typed by the user, and still hidden from every agent?

## value Moving between places costs nothing
The user changes place hundreds of times a day. Any place is one name away, and the previous place is one gesture away (except after a batch of cards, when they name the place), with nothing lost in the place they left.
test: Can the user reach this place by name from anywhere, and return in one gesture (or by name after a batch of cards), with the place they left as it was?

## value The phone is a full device
Every flow is possible on the phone. Where the thumb makes a flow longer, that is a cost chosen on purpose and written down, never a flow that the phone cannot do.
test: Can the user finish this flow with one thumb? If not, is the cost chosen on purpose and written in the module?
todo:
- a phone build · 2026-11-29 · future work: there is no phone build today; this value applies again once there is one

## non-goal A feed or inbox
A feed or inbox that the user scans from top to bottom to find what needs them. The deal hands them the next card instead.

## non-goal Fixed controls
A sidebar, tabs, or other fixed controls around the screen.

## non-goal An agent dashboard
A list or dashboard of agents. Agents are reached one level down from the work, when the user needs to inspect it.

## non-goal Channels, piles, and to-do lists
Channels with shared history, piles, and to-do lists for manual inbox sorting. Lightweight inline tags (`:rho`, `:roboman`) route work and narrow search without creating a channel feed or sorting pile; a card is answered with a reply or a verdict and goes away.

## non-goal Settings screens
Settings screens.

## non-goal Other people as users
Other people as users. rho has no accounts, no sharing, and no view for anyone but its one user.

## non-goal A second product for the phone
A second product for the phone. The phone shows the same places and runs the same flows, with a thumb instead of keys.
todo:
- a phone build · 2026-11-29 · future work: there is no phone build today; when it comes, it is this same product

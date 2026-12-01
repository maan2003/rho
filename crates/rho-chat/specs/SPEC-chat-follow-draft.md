# SPEC-chat-follow-draft: New messages preserves the reader's place

## Record justification

The chat fold knows which messages arrived or was edited; only the editor knows whether the draft is inline or projected over the history.

## Contract

The newest message appears below the draft. A viewport at the top stays there. When the draft is stuck, the history viewport preserves its place, subject to document bounds, and a muted `↑ new` marks kept project messages, and edits of kept messages, until the draft is inline again. The user's own pending and logged messages, and the user's own edits, never mark the notice. A send clears the draft and puts point in the new draft without following messages. A send from an inline draft, even one scrolled part way out of the window, leaves the window at the top of the document; a send from a stuck draft keeps the history viewport's place. Kept mail that arrives or is edited while the draft is stuck is unseen until the draft is inline again, and a reply sent meanwhile settles the thread only through what was seen. A thread brought back into view, by a deal or by `Places`, while mail it has not shown waits, whether it arrived while the thread was out of view or under its stuck draft, opens at the top on its newest message, so that message is seen and `done` settles it.

This implements [new messages land below the draft](../../../product/chat.md#rule-new-messages-land-below-the-draft).

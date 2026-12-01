# SPEC-chat-thread-entry: An opened thread starts at its top, on its newest message

## Record justification

The thread builds its displayed document from the chat fold, but the editor owns the viewport, and the frame decides whether a screen is opened or returned to among its recent places. Setting its top must not allow blank overscroll.

## Contract

A thread opened by name or by deal starts at the top, whether its view is new or kept from an earlier visit. A thread with messages opens with the focus on its newest message, message 1, just below the draft, so a key that acts on a message acts on the first press; the draft keeps any remembered position in its text. A fresh thread with no messages opens in its draft, writing. A card remembers how far its thread was read without selecting or addressing a message. A sent reply reaches the thread's agents and settles the thread through the newest mail in view when it was sent, even in the local outbox; mail after that still waits. Done settles the same way. Mail is in view once the top of the thread has been, on open or with the draft inline; mail that arrived while the draft was stuck, or while a terminal or desktop beside the thread was in view instead, is not. Done from such a pane settles nothing while unseen mail waits: the thread's column comes back into view instead. A thread brought into view, by deal, by name or as a recent place, shows its column, whatever pane it was left on. A host refusal restores the wait and retains the words in the thread, marked not sent, until the user writes them again in place and sends them, or sends them empty to drop them; the draft stays as it was throughout. A reply sent by name does not settle a card. Returning to it as a recent place (`tab`, `q`, or `enter` in a blank `Places`) changes neither its point nor its viewport, and neither does a restart of the window: where the reader left each thread is kept on the device. A search result still selects its match.

This implements `chat.Thread` in the [product model](../../../product/chat.md).

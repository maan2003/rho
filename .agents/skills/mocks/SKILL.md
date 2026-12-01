---
name: mocks
description: Puts a live interactive page, a mock, in a chat message or flash as a fenced `html` block with Preact, such as a decision deck, a form, a layout picker, a control or a chart, and receives what the user picks or types back as input with `rho.send`. Use when the user should choose, adjust or fill something in place instead of answering in prose.
---

# Mocks

A mock is a fenced ```` ```html ```` block at the top level of a message or flash you send with `chat.send`. The user's window runs it in place, between the message's words, in a sandboxed page of its own: the thread's colours and font, its buttons, fields and tables styled to match unless you style them. The user clicks its controls or picks them by keys, and types into its fields. A block inside a list or a quote shows as code.

## Write one

````
Which layout should the desk use?

```html
<div id="root"></div>
<script src="preact.js"></script>
<script src="preact-hooks.js"></script>
<script>
  const { h, render } = preact;
  const { useState } = preactHooks;
  function Pick() {
    const [note, setNote] = useState("");
    return h("div", null,
      ["A", "B", "C"].map(name =>
        h("button", { onClick: () => rho.send({ layout: name, note }) }, name)),
      h("input", { value: note, placeholder: "why", onInput: e => setNote(e.target.value) }));
  }
  render(h(Pick), document.getElementById("root"));
</script>
```
````

- Inline `<script>` runs. The only files a mock can load are `preact.js` (Preact 10, the global `preact`) and `preact-hooks.js` (the global `preactHooks`). Nothing else loads: no network, no files, no images or stylesheets by URL, no clipboard, no file picker, no links that open.
- A script that keeps the page busy for more than 2 s is stopped, and its last drawing stays with `mock stopped: busy for more than 2 s`. Keep work small; use timers for anything periodic.
- The mock runs only while the user has the thread in view. When they leave the thread it stops; when they come back it starts again from its source, so keep any state you need in what you send back, not in the page.

## Hear back from it

`rho.send(value)` sends `value` as JSON to you, the agent that wrote the message, from a click handler, an input handler or a timer alike. It arrives as tool input:

```
[#12 mock event from your message #34. Your mock's script sent it; it is no reply, and the message still waits for the user.]
{"layout":"B","note":"fewer columns"}
```

- Only a mock in your own message or flash to the user can send. A mock in the user's message, in rho's, or in another agent's message to you is read-only, and an event never goes to another thread or agent.
- One event is at most 4096 bytes of JSON. A mock may send 16 events at once and 4 a second after that; the rest are dropped. Send a choice when it is made, not on every keystroke.
- An event comes only from the version of the message the user sees. After you edit the message, its old mock is gone and the new words' mock starts afresh.
- An event is not the user's reply. It does not settle the message's card: the message still waits until the user replies or says done. Act on the event, then edit your message or flash to say what you did with it, or wait for the reply when the event is not enough.

---
name: canvas
description: Puts a page beside a thread's chat, a canvas, with `chat.canvas(thread, source)`, where `source` is a Preact page like a mock's. Use when the user should read or work with something too long or too wide for a message, such as a converted paper, a report with math, a dashboard or a long table, in a pane they slide to with `alt-l`.
---

# Canvas

A canvas is one page per thread, beside the chat. The user reaches it with `alt-l` (`alt-h` back), as a terminal or desktop attached to the thread. It fills its pane and scrolls there, unlike a mock, which sits between a message's words.

```python
chat.canvas(thread, source)   # set or replace the thread's canvas
chat.canvas(thread, None)     # take it away
```

- `source` is a JSX/TSX module, exactly as in a mock (load the `mocks` skill for what is in scope, styling, images by host path, and the 2 s busy limit). Export the page as `export default`.
- One canvas per thread. Calling `chat.canvas` again replaces it; the same source again changes nothing. The host keeps only the latest source.
- Nothing a canvas script sends with `rho.send` reaches you yet: use a mock in a message for choices.
- Say in a message that the canvas is there; setting it makes no card.

## A document with math: Typst → HTML

For a paper or report, write Typst and compile it to HTML with the Typst that `render_typst` uses (`import _rho; _rho.typst()` is its directory; run `bin/typst compile --features html --format html in.typ out.html`). Then put the body in the page:

```typst
#set text(fill: rgb(oklch(70.9%, 0.012, 95deg)))  // the thread's text colour, as plain sRGB
#show math.equation: it => if it.block { html.frame(it) } else { box(html.frame(it)) }
```

- `html.frame` draws math as SVG; without it Typst writes MathML, which the window does not draw.
- A fill of `currentColor` or `oklch(...)` draws nothing in an SVG here; `rgb(...)` does.
- Embed the body as a JSON string literal: `const HTML = <json>; export default () => <div dangerouslySetInnerHTML={{ __html: HTML }} />;`
- Cap wide display equations: `.doc svg { max-width: 100%; height: auto; }` on the block ones.

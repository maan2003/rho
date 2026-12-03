---
name: canvas
description: Puts a page beside a thread's chat, a canvas, with `chat.canvas(thread, source)`, where `source` is a Preact page like a mock's. Use when the user should read or work with something too long or too wide for a message, such as a converted paper, a report with math, a dashboard or a long table, in a pane they slide to with `alt-l`.
---

# Canvas

A canvas is one page per thread, beside the chat. The user reaches it with `alt-l` (`alt-h` back), as a terminal or desktop attached to the thread. It fills its pane as a web page fills a window, unlike a mock, which sits between a message's words and is as tall as its content:

- `100vh` is the pane's height, and the page scrolls itself, down and sideways; every wheel over it is the page's.
- The page owns its margins: the pane gives it none at the sides, so pad the page (`padding: 0 24px`).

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
- Typst writes `oklab(...)` fills for cetz and fletcher colours and gradients; the SVG reader drops them with an error. Convert them to `#rrggbb` in the HTML before you embed it.
- Figures drawn in cetz or fletcher go through `html.frame` as the math does, so they come out as SVG in the thread's colours. Guard `set page` with `context if target() != "html"` so the same file also compiles to a PDF.

## A long text: a strip of columns

A long text reads best as a strip of columns as tall as the pane, scrolled sideways. rho's multicol extensions do it: give each run of text a box like this, and keep headings, figures and wide tables between the boxes, full width.

```css
.strip {
  max-height: calc(100vh - 2em);
  overflow-x: auto; overflow-y: hidden;
  overscroll-behavior-x: contain;
  column-width: 30em; column-gap: 40px;
  --rho-column-strip: 0.75;   /* a short run stays one block; a long one becomes columns */
  --rho-column-snap: 0.25;    /* settle on a column's edge after a swipe */
  --rho-column-overhang: 1.4; /* an image may hang 1.4 columns wide */
  --rho-column-pips: 14px 3px 5px 9px;
}
```

The page then scrolls down from one strip to the next, and each strip sideways under the pointer.

## A big page: apply it in chunks

Every script job of a page, its layout included, has the 2 s busy limit, and a paper with its figures as SVG runs to megabytes. Split the HTML into chunks of a few hundred kB at top-level blocks and add one per timer, so each job is short and the first screen shows at once:

```jsx
const CHUNKS = [/* html, html, ... */];
export default () => {
  const [n, setN] = useState(1);
  useEffect(() => { if (n < CHUNKS.length) { const t = setTimeout(() => setN(n + 1), 0); return () => clearTimeout(t); } }, [n]);
  return <div class="doc">{CHUNKS.slice(0, n).map((html, i) => <div key={i} dangerouslySetInnerHTML={{ __html: html }} />)}</div>;
};
```

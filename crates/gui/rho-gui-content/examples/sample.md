## Island sandbox: status

The content crate now renders **Markdown**, keeps raw HTML as text, and runs
`html` blocks as islands. Raw HTML stays inert: <img src=x onerror=alert(1)> and
<script>alert("hi")</script> show as text.

| block | becomes | sandbox |
|---|---|---|
| prose | escaped HTML | no raw HTML, no `javascript:` links |
| ```` ```typst ```` | code, for now | — |
| ```` ```html ```` | an island | no network, no files, 2 s busy limit |

- [x] escape raw HTML
- [x] islands with Preact
- [ ] diagrams from HTML/JS

```typst
#import "@preview/fletcher:0.5.8": diagram, node, edge
#diagram(node((0, 0), [A]), edge("->"), node((1, 0), [B]))
```

```html
<style>
  .counter { font: 15.5px/24px sans-serif; color: #d8d4c8; padding: 12px; background: #2b3129; }
  .counter button { margin-right: 8px; }
</style>
<div id="root"></div>
<script src="preact.js"></script>
<script src="preact-hooks.js"></script>
<script>
  const { h, render } = preact;
  const { useState } = preactHooks;
  function Counter() {
    const [n, setN] = useState(3);
    return h("div", { class: "counter" },
      h("button", { onClick: () => setN(n - 1) }, "−"),
      h("button", { onClick: () => setN(n + 1) }, "+"),
      h("span", null, "Preact in an island: " + n));
  }
  render(h(Counter), document.getElementById("root"));
  fetch("https://rho.example/").catch(e => document.body.append("fetch refused: " + e.message));
</script>
```

See https://rho.example/runs/42 for the run.

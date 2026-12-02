## Island sandbox: status

The content crate now renders **Markdown**, keeps raw HTML as text, and runs
`jsx` blocks as islands. Raw HTML stays inert: <img src=x onerror=alert(1)> and
<script>alert("hi")</script> show as text.

| block | becomes | sandbox |
|---|---|---|
| prose | escaped HTML | no raw HTML, no `javascript:` links |
| ```` ```typst ```` | code, for now | — |
| ```` ```html ```` | code | — |
| ```` ```jsx ```` | an island | no network, no files, 2 s busy limit |

- [x] escape raw HTML
- [x] islands with Preact
- [ ] diagrams from HTML/JS

```typst
#import "@preview/fletcher:0.5.8": diagram, node, edge
#diagram(node((0, 0), [A]), edge("->"), node((1, 0), [B]))
```

```jsx
export default function Counter() {
  const [n, setN] = useState(3);
  const [refused, setRefused] = useState("");
  useEffect(() => {
    fetch("https://rho.example/").catch(e => setRefused(e.message));
  }, []);
  return (
    <div class="counter">
      <style>{`
        .counter { font: 15.5px/24px sans-serif; color: #d8d4c8; padding: 12px; background: #2b3129; }
        .counter button { margin-right: 8px; }
      `}</style>
      <button onClick={() => setN(n - 1)}>−</button>
      <button onClick={() => setN(n + 1)}>+</button>
      <span>Preact in an island: {n}</span>
      {refused && <p>fetch refused: {refused}</p>}
    </div>
  );
}
```

See https://rho.example/runs/42 for the run.

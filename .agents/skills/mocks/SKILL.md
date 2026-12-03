---
name: mocks
description: Puts a live interactive page, a mock, in a chat message or flash as a fenced `jsx` block of Preact components, such as a decision deck, a form, a layout picker, a control or a chart, and receives what the user picks or types back as input with `rho.send`. Use when the user should choose, adjust or fill something in place instead of answering in prose.
---

# Mocks

A mock is a fenced ```` ```jsx ```` block at the top level of a message or flash you send with `chat.send`. The user's window runs it in place, between the message's words, in a sandboxed page of its own: the thread's colours and font, its buttons, fields and tables styled to match unless you style them. The user clicks its controls or picks them by keys, and types into its fields. A block inside a list or a quote shows as code, and so does every other fence: ```` ```html ```` is plain code like any language.

## Write one

````
Which layout should the desk use?

```jsx
export default function Pick() {
  const [note, setNote] = useState("");
  return (
    <div>
      <style>{`.pick button { margin-right: 8px; }`}</style>
      <div class="pick">
        {["A", "B", "C"].map(name => (
          <button onClick={() => rho.send({ layout: name, note })}>{name}</button>
        ))}
      </div>
      <input value={note} placeholder="why" onInput={e => setNote(e.target.value)} />
    </div>
  );
}
```
````

- The block is a script in JSX, or in TSX: type annotations, interfaces, generics such as `useState<string>("")`, `as const` and enums all work, and are stripped before it runs (nothing checks the types). Preact 10 is behind it. Export the page as `export default`: a component (`export default function App() { ... }`, or an arrow) is rendered as `<App />`, and an element (`export default <p>Done</p>;`) is rendered as it is, into the page's empty `<body>`. Without a default export nothing shows unless the script calls `render(<App />, document.body)` itself.
- In scope without imports: `h`, `Fragment` (`<>...</>` works too), `render`, `Component`, `createContext`, `createRef`, every Preact hook (`useState`, `useEffect`, `useMemo`, `useRef`, `useCallback`, `useReducer`, `useContext`, `useLayoutEffect`, `useId`), and `rho`. An import from `preact` or `preact/hooks` is allowed but needless; any other import stops the mock.
- Style with `<style>{`...`}</style>` inside the JSX, or a `style` string or object. `class` and `className` both work.
- A block that does not parse as TSX runs nothing and shows the line at fault under it, as `mock stopped: line 3: …`.
- An `<img src>` path draws a file as you see it on your host: absolute (`/tmp/plot.png`, `/src/rho/out/plot.png`) or relative to your working directory (`out/plot.png`). It must be a PNG, JPEG, WebP, GIF or SVG of at most 10 MiB. A relative path that climbs above your working directory with `../` does not resolve; write that one absolute. The window reads each path once per version of the message, so after you change the file, edit the message or use a new path.
- An `@font-face` loads a TTF or OTF font the same way, by its path on your host, and the mock sets text in it: `@font-face { font-family: Literata; src: url(/tmp/fonts/Literata.ttf); }`, then `font-family: Literata, 'Rho Font'`. Name the family in the rule; the font is that mock's alone. WOFF and WOFF2 do not load.
- Nothing else loads: no network URLs or stylesheets, no `fetch()`, no clipboard, no file picker, no links that open.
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

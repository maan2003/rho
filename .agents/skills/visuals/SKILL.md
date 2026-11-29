---
name: visuals
description: Draws a diagram, chart, table, sequence or annotated code to a PNG with `render_typst` and Typst, in rho's look, to check with `view_image` and show in a chat message. Use when a picture says it better than words, such as how parts of a system connect, who sends what to whom, numbers before and after, or the lines that matter in some code.
---

# Visuals

`render_typst(source)` draws Typst source to a PNG as wide as the chat column, in the thread's colours and font, and returns its path, in rho's own directory for the workset, outside your repositories. Use it when the reader would otherwise rebuild the picture in their head: parts and the flow between them, messages between actors in order, numbers to compare, a table where one row matters, or code with the lines that matter marked. A sentence or a plain code block is better for anything smaller.

## Render, look, send

1. Render: `path = render_typst(source)`. The source is Typst markup after rho's prelude, so it starts with the drawing itself, as in the examples below.
2. Look: `view_image(path)`. Check every render before you send it: no text overlaps a line or another label, nothing is cut off at an edge, every label is readable, and the drawing says what you meant. Fix the source and render again until it does.
3. Send: put `![what it shows](path)` in the message. The user sees the image.

A source Typst cannot render raises with Typst's diagnostics; `source:3:5` is line 3, column 5 of your source. Files the source reads, such as `json("frames.json")`, are relative to the notebook's directory; pass `root="/src/repo"` to read from elsewhere in the workset, and paths are then relative to that root. Nothing outside the root is read and nothing is downloaded.

## What the prelude gives

The page is the column's width (390 pt) and grows to fit; text is Rho Font at 10 pt on the thread's dark surface. Colours, for strokes, fills and text: `ink` (text), `title`, `quiet`, `surface` (the page), `raised`, `seam`, and the hues `amber` (also `accent`), `blue`, `teal`, `red`, `green`, `violet`.

Diagrams, with [fletcher](https://typst.app/universe/package/fletcher) (`node`, `edge`, and the module as `fletcher`):

- `diagram(..)`: fletcher's diagram in rho's look, centred; one wider than the column is scaled down to fit. Positions are `(column, row)`.
- `part(name, sub)`: a node's label, its name over a quiet line saying what it does.
- `lane(name, pos)`: a lane's name in quiet capitals at `pos`.
- `divide(y)`: among a diagram's parts, a dashed line across it at row `y`, between lanes.
- `note(pos)[words]`: quiet words at `pos` with no box. Edge labels are quiet already.
- `small[words]`: quiet small words anywhere.

Charts: [lilaq](https://lilaq.org) as `lq`, with rho's colours for series, grid and legend.

Sequences: [chronos](https://typst.app/universe/package/chronos) as `chronos`; draw with `par(name)` and `seq(from, to, comment: [..])`, chronos's `_par` and `_seq` in rho's colours, inside `chronos.diagram({ .. })`.

Code: every fenced block is drawn by [codly](https://typst.app/universe/package/codly) 2.0 with line numbers. For marks, write `#codly.new(raw block, ..)` with:

- `highlights: ((line: 12, start: 5, end: 20, tag: [why]),)`: a box around characters `start` to `end` of a line, counted from 1 and inclusive, with an optional tag. `line` is the number shown, after `offset` and skips.
- `annotations: ((start: 3, end: 6, content: [why]),)`: a brace beside lines 3 to 6 of the code as written, with a note. Give a long note a width: `content: block(width: 90pt)[..]`.
- `offset: 40`: number the first line 41. `skips: ((2, 6),)`: a `…` row before line 2 of the code as written, numbering on 6 further.

Also bundled, imported by the source: `@preview/cetz:0.5.2` and `@preview/cetz-plot:0.1.4` (drawing, plots), `@preview/timeliney:0.4.0` (timelines). They do not know rho's colours: pass `ink`, `quiet` and the hues yourself.

## Examples

A flow between parts, in two lanes:

```typst
#diagram(
  lane("Agent host", (-0.3, -0.8)),
  lane("Your laptop", (-0.3, 0.9)),
  divide(0.6),
  node((0, 0), part("Agent", "sends a message"), stroke: accent, name: <agent>),
  node((1.4, 0), part("Mail log", "post · edit · delete"), stroke: teal, name: <log>),
  node((1.4, 1.5), part("Heads copy", "one row per message"), stroke: blue, name: <heads>),
  node((2.6, 1.5), part("Thread", "what you read"), stroke: blue, name: <thread>),
  note((0, 1.5))[A start reads the heads \ and replays nothing.],
  edge(<agent>, <log>, "-|>"),
  edge(<log>, <heads>, "-|>", [iroh · after your cursor], label-side: left),
  edge(<heads>, <thread>, "-|>"),
)
```

Before and after, charted from the data in `frames.json`:

```json
{"steps": ["handlers", "poll p99", "paint"], "before": [23, 27.5, 12], "after": [0.2, 0.86, 1.1]}
```

```typst
#let frames = json("frames.json")
#let n = frames.steps.len()
#lq.diagram(
  width: 100%,
  height: 5cm,
  title: [j/k on a 4300-message thread, ms],
  xaxis: (ticks: frames.steps.enumerate()),
  lq.bar(range(n), frames.before, offset: -0.2, width: 0.4, label: [before]),
  lq.bar(range(n), frames.after, offset: 0.2, width: 0.4, label: [after]),
)
```

A table with the row that matters marked:

```typst
#table(
  columns: (auto, 1fr, 1fr),
  align: (left, right, right),
  fill: (x, y) => if y == 2 { amber.transparentize(80%) },
  table.header[Step][Before][After],
  [Handlers], [23 ms], [0.2 ms],
  [Poll p99], [*27.5 ms*], [*0.86 ms*],
  [Paint], [12 ms], [1.1 ms],
)
```

Who sends what to whom, in order:

```typst
#chronos.diagram({
  par("GUI")
  par("Host")
  par("Worker", display-name: [Notebook worker])
  seq("GUI", "Host", comment: [attach])
  seq("Host", "Worker", comment: [start the notebook])
  seq("Worker", "Host", comment: [a frame], dashed: true)
  seq("Host", "GUI", comment: [the frame], dashed: true)
})
```

Code with the lines that matter marked:

````typst
#codly.new(
  ```rust
  fn rescan_activity(&mut self, thread: MessageId) {
      let mut activity = Activity::default();
      let order: Vec<_> = self.reading_order(thread).collect();
      for id in order {
          self.fold_in(&mut activity, id, true);
      }
      self.activity.insert(thread, activity);
  }
  ```,
  offset: 40,
  skips: ((2, 6),),
  highlights: ((line: 49, start: 25, end: 50, tag: [whole thread]),),
  annotations: ((start: 3, end: 6, content: block(width: 90pt)[quadratic when many flashes were deleted]),),
)
````

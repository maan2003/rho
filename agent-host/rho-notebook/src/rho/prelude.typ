// The prelude of render_typst (rho/tools.py): rho's look, a page as wide
// as the chat column, fletcher with helpers, and styled codly, lilaq and
// chronos. An agent's source follows it.
#import "@preview/fletcher:0.5.8" as fletcher: node, edge
#import "@preview/codly:2.0.0" as codly
#import "@preview/lilaq:0.6.0" as lq
#import "@preview/zero:0.6.1"
#import "@preview/chronos:0.3.0"

// The colours of rho's bundled theme (rho-gui-frame, Rho OKSolar P3).
#let surface = oklch(23.0%, 0.018, 150deg)
#let raised = oklch(27.8%, 0.016, 150deg)
#let seam = oklch(32.0%, 0.018, 150deg)
#let ink = oklch(70.9%, 0.012, 95deg)
#let title = oklch(78.0%, 0.012, 95deg)
#let quiet = oklch(56.0%, 0.012, 110deg)
#let amber = oklch(79.5%, 0.145, 78deg)
#let blue = oklch(78.0%, 0.105, 230deg)
#let teal = oklch(72.0%, 0.072, 185deg)
#let red = oklch(75.0%, 0.145, 25deg)
#let green = oklch(78.0%, 0.140, 135deg)
#let violet = oklch(76.0%, 0.130, 305deg)
#let accent = amber

// The chat column is 520 px wide and the PNG is drawn at 2x.
#set page(width: 390pt, height: auto, margin: 12pt, fill: surface)
#set text(font: "Rho Font", size: 10pt, fill: ink)
#set line(stroke: 0.7pt + quiet)
#set table(stroke: 0.5pt + seam, inset: 6pt)
#show table.cell.where(y: 0): set text(fill: title, weight: "bold")

// Quiet small words: a note, a label, an axis.
#let small(body) = text(size: 8.5pt, fill: quiet, body)

// -- diagrams (fletcher) ------------------------------------------------------

// A part of a system: its name over a quiet line saying what it does.
#let part(name, sub) = [#text(size: 11pt, fill: title, name) \ #small(sub)]
// Words at `pos`, with no box around them.
#let note(pos, body) = node(pos, small(body), stroke: none, fill: none)
// A lane's name, in quiet capitals, at `pos`.
#let lane(name, pos) = node(
  pos,
  text(size: 7.5pt, fill: quiet, tracking: 1pt, upper(name)),
  stroke: none,
  fill: none,
  inset: 0pt,
)
// Among a diagram's parts: a dashed line across it at row `y`, between lanes.
#let divide(y) = (rho-divide: y)
#let _divided(it) = type(it) == dictionary and "rho-divide" in it

// fletcher's diagram in rho's look, centred, and scaled down to the
// column when wider.
#let diagram(..args) = {
  let parts = args.pos().filter(it => not _divided(it))
  let ys = args.pos().filter(_divided).map(it => it.rho-divide)
  let look = (
    spacing: (12mm, 8mm),
    node-stroke: 0.7pt + quiet,
    node-inset: 7pt,
    node-corner-radius: 3pt,
    node-shape: rect,
    edge-stroke: 0.7pt + quiet,
    mark-scale: 70%,
    crossing-fill: surface,
    label-wrapper: edge => box(small(edge.label), inset: .2em, radius: .2em, fill: surface),
    render: (grid, nodes, edges, options) => fletcher.cetz.canvas({
      fletcher.draw-diagram(grid, nodes, edges, debug: options.debug)
      if ys.len() > 0 and nodes.len() > 0 {
        let left = calc.min(..nodes.map(n => n.pos.xyz.at(0) - n.size.at(0) / 2))
        let right = calc.max(..nodes.map(n => n.pos.xyz.at(0) + n.size.at(0) / 2))
        for y in ys {
          let (_, at) = fletcher.uv-to-xy(grid, (0, y))
          fletcher.cetz.draw.line(
            (left, at),
            (right, at),
            stroke: (paint: seam, thickness: 0.7pt, dash: "dashed"),
          )
        }
      }
    }),
  )
  let drawn = fletcher.diagram(..parts, ..(look + args.named()))
  align(center, layout(room => {
    let width = measure(drawn).width
    if width > room.width { scale(room.width / width * 100%, reflow: true, drawn) } else { drawn }
  }))
}

// -- code (codly) -------------------------------------------------------------

// A TextMate theme in rho's colours for code's syntax.
#let _syntax = {
  let rule(scope, color) = (
    "<dict><key>scope</key><string>" + scope + "</string><key>settings</key><dict>"
      + "<key>foreground</key><string>" + rgb(color).to-hex() + "</string></dict></dict>"
  )
  bytes(
    "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>settings</key><array>"
      + "<dict><key>settings</key><dict><key>foreground</key><string>"
      + rgb(ink).to-hex() + "</string></dict></dict>"
      + rule("comment", quiet)
      + rule("keyword, storage", violet)
      + rule("string", green)
      + rule("constant", amber)
      + rule("entity.name.function, support.function, support.macro", blue)
      + rule("entity.name.type, entity.name.class, support.type", teal)
      + "</array></dict></plist>",
  )
}
#show: codly.theme(
  "dark",
  foreground: ink,
  muted: quiet,
  fill: raised,
  accent: amber,
  stroke: 0.5pt + seam,
  header-fill: seam,
  footer-fill: seam,
  bubble-fill: seam,
  syntax: _syntax,
  highlight-colors: (amber, blue, teal, red, green, violet),
  highlight-fill: color => color.transparentize(82%),
  annotation: (text: (font: "Rho Font", size: 8.5pt, fill: quiet)),
  lang: (display-name: false, display-icon: false),
)
#show raw: set text(size: 8.5pt)
#show raw.where(block: true): codly.new

// -- charts (lilaq) -----------------------------------------------------------

#show: lq.set-diagram(cycle: (blue, amber, teal, red, green, violet))
#show: lq.set-grid(stroke: 0.5pt + seam)
#show: lq.set-legend(fill: surface, stroke: 0.5pt + seam)
#show: lq.set-spine(stroke: 0.7pt + quiet)
#show: lq.set-tick(stroke: 0.7pt + quiet)
// Tick numbers in text, so in Rho Font, rather than in math.
#zero.set-num(math: false)

// -- sequences (chronos) ------------------------------------------------------

// chronos's participant and message in rho's colours; draw them inside
// `chronos.diagram({ ... })`.
#let par(name, ..args) = chronos._par(name, color: raised, ..args)
#let seq(from, to, ..args) = chronos._seq(from, to, color: ink, ..args)

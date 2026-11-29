# Review: Blitz migration — differences from rho-gui

- **Date:** 2026-11-29
- **Commit:** `367b3a7a9` (gui2), kept current since
- **Compared against:** gpui rho-gui at `6041bc727^` (build `d08fbdfb0`), heavy-workday rig at 1280×832
- **Sources:** the engineers who ported each screen (rla2, 893fq, jwff, ijzb, wu0, c7o1, gft5, 4sr5)

Each item is one line: what differs, then why. The why is one of: bug fix, Blitz limit, safety, or deliberate design. Open gaps (gpui behaviour still missing) and items waiting on the user are in their own sections.

## Deliberate differences

### All screens
- Text uses linear-light glyph blending, so its weight matches gpui's on Linux; macOS gets Safari's embolden. Before this, Blitz text was lighter and thinner. — bug fix
- Editor text (drafts, the idea's words, notes and every editor field) takes the same linear-light glyph ink as the page's text. Before, it was drawn as bare outlines and about a quarter lighter than gpui's. — bug fix
- There is no phone build today. index.md keeps the phone as a `todo:`; the area modules no longer describe it. — deliberate design
- One-line text that overflows ends in `…` through CSS `text-overflow`, cut at the visible edge when the box scrolls. — bug fix
- A title cut before the notch reads `checks on …` where rho-gui gave `checks on…`, because Blitz cuts after the space. — Blitz limit
- The CPU renderer draws a frame again only where it differs from the last, on up to 8 threads; a frame that scrolls the thread or a strip is drawn whole. Key-to-frame is about 2 ms at the median for j/k with mail arriving, and up to 25 ms for whole frames, and 50–70 ms to open a 320-message thread (8 cores, 2560×1664). The GPU renderer is unmeasured. — Blitz limit

### Window: title row, prompts, `:`
- In `:`, words after any command that acts on what is here and takes no value name a place: the desk's mute, unmute, unsnooze and done, raw page and desktop, open transcript, and the agent commands. In gpui only the agent commands did this. — deliberate design (`Target::Here` in gui2)
- A command run at a place it was typed with sees that place as its own card, with no screen point. — deliberate design (gpui's `Subject::Own`)
- The prompt's caret is drawn still; rho-gui's blinked. No editor in gui2 blinks. — deliberate design (caret decided 2026-11-29)
- While a Terminal is in view, the whole window (title row, status bar, prompt) is set in the terminal's monospace face. — deliberate design (window.md "A terminal's face")

### Desk and Usage
- A project's stops share one row keyed by the project's name, not its address, because a screen sees only the card's context. Two projects with the same name on one host would share a row. — deliberate design
- A project's hidden `also` alias (`tide@lab`) comes from the host's name, because gui2 lists threads, not projects, in Places. — deliberate design
- Usage day labels sit up to 1px off gpui's (801–809 px against 801–808 px). — Blitz limit

### Hosts and projects
- Approving or removing a device waits for the host and echoes `asking lab…` first. An answer that arrives while another prompt is open says to run it again. gpui echoed at once. — deliberate design
- `set project mode` has no inline validator: an answer that is not a mode echoes `choose one or per idea` rather than blocking enter. — deliberate design

### Thread
- The sheet starts 36 px from the window's left edge, the user's bars in a 12 px gutter left of the words, rather than 128 ch centered as in rho-gui: on a wide window the centered margin left the words far from the left while long messages ran to the right edge. — deliberate design (design.md `sheet edge`, user 2026-11-29)
- On a message, `r` and `enter` (where nothing opens) start writing at the end of the draft. In rho-gui, `r` was Helix replace and `enter` on plain text did nothing. On the draft, `r` is Helix replace as in rho-gui, and `enter` writes in it. — deliberate design
- `i`, `a`, `A`, `I`, `o` and `O` pressed on a message write at the draft's end; rho-gui moved to the draft's start and ran the key there. With the point on the draft, every Normal key is the draft editor's own Helix key, as in rho-gui's one editor. Only `j` off its last line, `k` off its first, `gg`, `G`, `ctrl-u`/`ctrl-d` and the window's keys act on the thread. — deliberate design (the from-a-message half)
- `/` from the draft lights matches as it is typed, and the mail's matches stay lit after enter. — deliberate design (gui2's reader)
- A long thread draws only the messages near the view. A key that reaches a message not drawn yet (`G`, `gg`, `/`, `n`, a Places jump, back) draws it first, then acts on it. Nothing draws the whole thread. — deliberate design (open-time speed)
- A message too tall for the thread's visible height reads in columns, which Blitz lays out from the thread's CSS: two balanced columns filling the words' box when it fits in two, else a strip of such columns up to the thread's view high, lowered to even out its last column, that scrolls sideways a column at a time with the point, with a chevron and a bar in `attention` in the margin on each side that has more columns; rho-gui showed every message in one column. — deliberate design (chat.md `rule a long message reads as a strip of columns`)
- `ctrl-e`/`ctrl-y`, `ctrl-f`/`ctrl-b` and `zt`/`zz`/`zb` keep the point flush with the window's edge, as the reader's `j`/`k` already did; rho-gui kept Zed's 3-line scroll margin. — deliberate design

### Message body and links (Thread, Transcript)
- Markdown is drawn as HTML with CSS. gpui showed the source in an editor buffer with the markup hidden. — Blitz limit
- Raw HTML in a message shows as typed text. Links to `javascript:`, `vbscript:`, `file:` or `data:text` are dropped. — safety
- An image an agent attached to its message (`![alt](path)`, read by the agent's host when it sends) draws from the bytes its host sent, no wider than the column, and `y` copies it as that Markdown. Any other image, and every image in the transcript, shows as a link to its address, worded with its alt text, and is never loaded. — safety
- A top-level ```` ```html ```` block runs in place as a sandboxed mock: no network, files, clipboard or links, and it is stopped after 2 s busy. gpui showed it as code. — deliberate design (chat.Mock)
- Text wraps at an 80ch measure, a few letters wider than gpui's. — Blitz limit
- Ordered-list numbers sit at a slightly different offset. — Blitz limit
- A code fence keeps a blank row before and after it. — Blitz limit
- Clicking a link opens it as a rho page through `open page`, as `enter` does. Nothing goes to the system browser or mail client. — safety
- `enter` or a click on a link that is not http or https (`mailto:`, `tel:`, a bare `github.com/x`, `#fn-1`) echoes `nothing opens <link>`. gpui read `mailto:a@b.c` as `https://b.c`. — bug fix

### Transcript
- A step's wrapped rows hang at N·ch under a line with N leading spaces. Rho Font's space is narrower than `0`, so they sit about 1px per space right of gpui's. — Blitz limit (CSS has no unit for a space's width)
- A call's output over 8 KB is laid out in parts of up to 200 lines or 8 KB, and only the parts near the view are. A line over 8 KB is cut into parts at a letter, so it breaks at each part's edge where gpui wrapped it whole; a yank across that edge has a line break there, and a search misses a match that crosses it. — deliberate design (laying out one 170 KB line takes about 43 ms)

### Notes
- The Notes list opens on its first row, the note last written; rho-gui's opened on its last row. — deliberate design (the user's, 2026-11-29)

### Raw places (Page, Terminal, Desktop)
- A place restored at start opens in NOR, so keys typed after a restart reach no shell, desktop or site. Opening one by a command, a link or Places still opens INS. gpui restored them live in INS. — safety
- A guest surface sits under a title row like any screen, not full-bleed from the top. — deliberate design (window.md, design.md)

### Editor (notes, composer, shell line, terminal NOR)
- `ctrl-d`/`ctrl-u` move the caret half the editor's height and the view follows, rather than scrolling the view by half a page. Only editors that scroll take them. — deliberate design
- `j`/`k` and `gj`/`gk` both move by display rows, as `j`/`k` already did. — deliberate design
- `+`, `enter` and `ctrl-m` don't land on an empty last line after a trailing newline. — deliberate design
- `|` past the line's end goes to the line's last letter. — deliberate design
- In editors as tall as their text, which don't scroll themselves, `H`, `M`, `L` and `gt`, `gc`, `gb` pass through, like `zz`/`zt`/`zb`. — deliberate design
- `gq` rewraps only at whitespace, keeps no comment or list prefix, and takes only an object; a motion after `gq` cancels it. — deliberate design
- These keys are not bound, because gui1 bound them but they did nothing there (checked in vendor/zed). — deliberate design
  - `ctrl-o`, `ctrl-i`, `ctrl-s`: pane and workspace actions, and gui1 had no pane.
  - `z enter`, `z .`, `z -`: `workspace::SendKeystrokes`, which only a workspace handles.
  - `g .`, `g v`: vim marks, which return none without a workspace.
  - `g f`: `OpenSelectedFilename` returns early without a workspace.
  - `Z Z`, `Z Q`: `pane::CloseActiveItem`.
  - `ctrl-g`: `vim::ShowLocation`, whose status label gui1 never drew.
- `g w` draws its jump labels in the design's "keys in motion" colour, oklch(82.0% 0.125 185), not Zed's `vim_helix_jump_label_foreground`. The words, label order, fitting, Move/Extend and cancelling follow Zed's helix jump. — deliberate design
- `g;` and `g,` group the change list by text line, where Zed's vim grouped it by display row. Only soft-wrapped lines tell the two apart. — deliberate design

## Open gaps

### All screens
- Right-to-left lines are clipped without `…`.

### Window: title row, prompts, `:`
- On a narrow window, a heading's context and marker run flush against the notch, not 12px before it. The shared Heading clips into its right padding.
- The status bar is a fixed 14.5px everywhere. gpui drew it in the text style of the editor in view: 15.5px over most editors, 14px in terminal INS and screens without an editor.
- If a command run at a typed place opens a prompt, that prompt's answer runs at the place in view. For the agent commands the result is the same, because the prompt holds its agents.

### Thread
- A message whose html island reports its height after a quick `G` can push the oldest message below the window.
- `/` pressed right after `j`, before the reader has moved, searches the draft.
- In a thread of thousands of messages, a search's `N of M` echo comes a few frames after the point lands, once every message is counted. gpui said it at once. — deliberate design (counting a 4300-message thread in one frame took 23 ms)
- `enter` on a link whose target was dropped echoes `nothing opens this link`, but a click on it does nothing and says nothing.

### Idea composer
- The `in:` value `one` reads as bright as a chosen place. rho-gui showed `one` and the model as quiet hints.
- `ctrl-alt-m` from a Terminal opens the composer with `to:`, `in:` and `on:` empty. gpui filled them from the terminal's workset (`nightly`, `new`, `sol-medium`).

### Shell
- With an empty prompt in NOR, the block point is 8px wide; gpui's is 14px.
- A refused or failed shell shows its error above an empty input line. gpui replaced the editor with one muted note, `shell of <agent>: <error>`.

### Editor
- `h`/`l`, `r` and `~` step by character, not by grapheme cluster.
- Only one selection. Multi-cursor (`C`, `alt-C`, `s`, `alt-s`…), registers (`"`), macros (`q`/`Q`) and marks are missing.
- `.` repeat, `s`, `ctrl-a`/`ctrl-x`, `=`, the case keys (backtick and alt-backtick) and `R` are missing.

## Clarification needed
- Window: `?` asks `rsearch:`, and a search on a screen the user reads wraps round the end without saying so. The lists (Notes, Usage) take other keys. Keep the rule for every screen, or narrow it to screens that read and write text? (window.md `concept Screen`)
- Deal: should `undo` open the card it brings back, or leave the user where they are? (deal.md)
- Usage: should a host's failed answer go to the echo line, or into the chart's words? (usage.md)
- Thread, Mock: the pick key is `g f`, because `f` already finds a letter when reading, and labels go only on mock controls, not the thread's links. Keep `f` and the links in the rule, or take the built behaviour? (chat.md `concept Mock`)
- Notes: `unsnooze note` exists only in code. Keep it beside `space d`, or drop it? `space s` on a note with no text yet is refused (`the note is empty`), where gpui set a reminder no card could carry; is that right? (notes.md `concept Note`)
- Agents: window.md lists Terminal and Desktop as screens that are not cards, but rho-gui let them take the verdicts of the card the user stepped down from, as a Transcript does. Which holds? (agents.md)
- Browser: a tab the site closes also closes its page, as in rho-gui. Should the page stay instead and say its tab went? (browser.md)
- Browser: a bookmark reuses the tab already at its address, as in rho-gui. Should it always open a fresh one? (browser.md)

## Record mismatches (not migration differences)
- chat.md's Thread `loading` state says `connecting to <host>…`. gui2 says `reading the mail…`, and neither string is in rho-gui's thread.

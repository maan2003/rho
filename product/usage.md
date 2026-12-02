# usage

Usage shows what the agents have spent and how much of each account's allowance is left, so the user can see when they are about to run out.

## concept Chart
purpose: show the agents' spending or allowance over the last week or month.
principle: agents slow down; the user opens `rate limit · 7d` from `window.Places` (or `open usage` from `window.Commands`) and reads that one Claude account has 18% left and another has plenty; they run `switch claude account` and both running and new Claude agents immediately use the account with room.
sees: the chart's name and how far back it looks; the answer in words; the picture, with the days named under it.
does:
- open, from `window.Places` with `usage` (or `open usage` from `window.Commands`): open a chart (typing `usage` puts `rate limit · 7d` first)
- switch window or chart in place: change between `7d` and `30d`, or switch among the four pictures, keeping one `Chart` screen rather than opening separate screens
- switch claude account, from `window.Commands` anywhere (inline `switch claude account lab/work` or prompt, or by stepping to an allowance row with `j`/`k` and pressing `enter`, or picking it with `f`): from `window.Commands` it defaults to every attached host currently on the empty account; a row such as `lab/work` switches that host only; **both already-running Claude agents (on their next request) and newly started Claude agents** use the switched account so stalled work unblocks immediately. When a Claude account's allowance runs empty, rho surfaces **one** per-account `needs you` card across attached hosts (`claude/<account> allowance empty · N threads wait`) that opens `usage.Chart`, chimes when blocking a live thread, takes `space s` (with `until reset` as its time) and `space-j` skip, and clears automatically once the active account has room (by switching accounts or after reset) — never N per-thread stop cards. (GPT account switching is already automatic on the host.)
todo:
- auto-rotate Claude accounts on the host like GPT · 2026-11-27 · keep manual `switch claude account` plus the single per-account allowance card for now; design automatic Claude rotation later

The four pictures are:
- `rate limit`: how much of each account's allowance is left, over time
- `model cost`: what each model has cost, added up over the window, with only models that spent something named above the picture
- `model usage share`: which models did the work recently, and how much work there was
- `GPT agent cost`: how much a typical GPT agent costs and how much the costlier ones cost

A usage chart is not a thread card: `space` in `NOR` offers `f` places and `u` undo — plus `space s` (where `until reset` is a time it reads) while an allowance `needs you` card is active for this chart.

## screen Chart
answers: How much allowance is left on each account, and when does it reset?
shows:
- `Chart`: its name and window in the title row (`usage  rate limit  7d`, with no line under it repeating them; the spending charts keep their totals line, such as `$3.20 estimated API cost · 12 requests`), then `design.Allowance row` for each account (marking each host's active account with `★`, Claude and GPT alike), or the spending totals and the models that contributed
- `Chart`: the picture with valued marks at the left, each centred on its gridline (`100%` on the top one, `0%` on the bottom one), and named days below; the grid ends where the lit allowance row does, on the sheet's right edge, and each account has a hue of its own, in order cyan, amber, violet, lime, blue, emerald, so two accounts never read alike
states:
- empty: `no account has reported its allowance yet`, or `nothing spent in the last 7 days` (or 30); no empty picture
- loading: `waiting for the agent hosts' answer`
- partial: a known account without a report says `allowance not reported` beside accounts that have reported; any attached host that returned an error appears as one quiet row (`lab · no answer: no such method`) that stays while true
- error: `no agent host is attached`; while the chart is in view, an away host whose answers the chart shows (and may be stale) shows in red in the Top-Right Global Status Bar, while one the chart holds nothing from stays the calm quiet notice
- full: the allowance rows or spending totals, then the picture
keys:
- `j`, `k`: step through the rows (allowance rows and `lab · no answer: …` rows, stopping on the first and the last, never on the words above them; the point stays on its row as percentages update); `enter`, or `f` with a label on each account row: switch that row's host to that Claude account
- `/`, `?`, `n`, `N`: search chart text (echoes `search wrapped` on wrap)
- `] w`, `[ w`: switch between `7d` and `30d` in place
- `] v`, `[ v`: switch to the next or previous chart in place
- `space` (`f` places, `u` undo, plus `space s` while an allowance `needs you` card is active), `space-j` (`ctrl-j`), `tab`, `q`, `:`: `window.Screen`
starts: `Check what is left`

## rule a host that cannot answer is named
decided: 2026-11-30 · failed host answers stay visible as quiet inline rows on the chart rather than vanishing in a 4s echo
when an attached host answers a chart's question with an error, then the chart shows one quiet row per failed host (`lab · no answer: no such method`) that stays while true alongside what the other hosts answered.

## flow Check what is left
runs: 2 a week
day: Keep the work moving.
when: agents seem slow, or the user is about to start many of them
want: see how much allowance each account has left and when it resets
so that: the user moves Claude work onto an account with room (GPT accounts already rotate automatically on the host)
steps:
1. the user opens `window.Places` and chooses `rate limit · 7d` (or runs `open usage` from `window.Commands`)
2. the user reads the allowance rows; the picture shows how quickly the allowance has fallen
   - if they want a wider view or spending breakdown, they switch to `30d` or another chart in place
   - if a Claude account is low, they run `switch claude account` from `window.Commands`, which unblocks already-running Claude agents on their next request as well as new ones
system: asks every attached host when the chart opens, again every time the chart comes back into view, and again when a host comes back, and puts their answers together; rotates GPT accounts automatically and applies Claude account switches to running and new agents alike.
user: which chart, and whether to switch the active Claude account.
cases: no account has reported; an account has not reported a reset time; a reset time has passed since the last report; running Claude agents blocked on an empty account unblock immediately after `switch claude account`.

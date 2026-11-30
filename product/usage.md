# usage

Shows agent spend and remaining model allowance across attached hosts, and lets you switch Claude accounts in place when one runs low (GPT accounts rotate automatically on the host).

## The four charts (`rate limit · 7d` default)

Open via `usage` in `Places` (`rate limit · 7d` ranks first) or `open usage` in `Commands`. One `Chart` screen switches in place between windows (`7d` / `30d`) and four views:
1. **`rate limit`** — allowance left per account over time, with an allowance row above the chart (`★ lab · gpt/work  66% left · resets in 5.0d`, marking each host's active account with `★`, or `allowance not reported` / `last report before reset`).
2. **`model cost`** — total spend per model over the window (naming only models that spent).
3. **`model usage share`** — recent work share by model.
4. **`GPT agent cost`** — typical vs costlier GPT agent spend.

## Switching Claude accounts & empty-allowance card

- **Switch:** step allowance rows with `j`/`k` and press `enter` (or pick with `f`), or run `switch claude account` from `Commands` anywhere (defaults to every attached host currently on the empty account). **Both already-running Claude agents (on their next request) and new ones** immediately use the switched account.
- **When a Claude account hits 0%:** rho surfaces **one** per-account `needs you` card across attached hosts (`claude/<account> allowance empty · N threads wait`) that opens `usage.Chart` — never N per-thread stop cards.
  - Chimes and gets live priority boost if it blocks a live `<1h` thread.
  - Takes `space s` (with an `until reset` preset) and `space-j` skip.
  - Clears automatically once the active account has room (by switching accounts **or** after reset).

## Keys & failed hosts

- `j` / `k` — step allowance rows · `enter` / `f` — switch to that Claude account
- `] w` / `[ w` — toggle `7d` / `30d` · `] v` / `[ v` — next/prev chart view
- `/` / `?` / `n` / `N` — search chart text (echoes `search wrapped` on wrap)
- `space f` / `space u` (plus `space s` while an allowance card is active), `space-j`, `tab`, `q`, `:` — `window` keys
- **Failed host:** if an attached host returns an error, show one quiet inline row on the chart (`lab · no answer: no such method`) that stays while true alongside other hosts' answers — not a 4s echo.

## Decided & rejected

- **Decided (2026-11-30):** Single per-account snoozable allowance `needs you` card (clears on switch or reset); `j`/`k` + `enter`/`f` switching; inline quiet row for failed hosts; `/`/`?` search.
- **Rejected:** N per-thread stop cards when an account runs empty; 4-second echo for failed host answers on the chart.

## Later (`todo`)

- **Auto-rotate Claude accounts on the host** like GPT (2026-11-27).

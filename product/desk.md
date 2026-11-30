# desk

The desk is a calm, view-only glance at what waits — not an inbox or a place to edit.

## What you see

- **Top-left title row** (aligned to the `92 ch` table's left edge): `desk · N wait` (counted from local cache while hosts connect — never flashing a false `0 wait`) plus quiet `· M skipped` when cards are skipped.
- **Waiting table (`92 ch`, starting on row 1 after the `14 px` top gap):** Up to seven 1-line rows in deal order (including locally cached cards from `away` hosts), with no cursor and no row selection:
  - Subject (`🔒` prefix if local)
  - Optional exception tag (`failed` / `stopped` in `failed` color, `away` in `quiet`)
  - Right-aligned `quiet` primary `:label` (if any)
  - Right-aligned `quiet` age
- **Overflow:** `and N more · :rho` quietly below the seventh row.
- `away` hosts and active dealer focus stay in the Top-Right Global Status Bar (never repeated inside Desk).

## Keys

- `space-j` (`ctrl-j`) — deal the top card in active dealer focus
- Click a row — open that card (clicking overflow opens the 8th card)
- `i` — open a fresh unsent `Thread` in `INS`
- `tab` — return to the previous place
- `space f` / `space u` / `:` — standard `window` keys (never card verdicts)

## Cold return (`10 min`)

Returning after more than 10 minutes away (window unfocused or device idle) lands on **Desk** instead of the last screen — so `space-j` deals the next (or chimed) card instead of accidentally skipping the thread you left open before stepping away. Within 10 minutes, you stay where you left off.

## Decided & rejected

- **Decided (2026-11-30):** Keep the simple view-only `92 ch` text list (no cursor, no selection, no graphic widgets, no draft on Desk); `desk · N wait · M skipped`; `i` opens a real unsent `Thread`; `🔒` on local rows; `10m` cold return to Desk.
- **Rejected:** Ambient graphic widgets (stacked bars, horizon strips, tide bands, glyph grids); holding a single-slot unsent draft on Desk; interactive cursor/selection on Desk; per-label narrowed Desk; `moving` section for active non-waiting threads; immediate deal on bare `space`.

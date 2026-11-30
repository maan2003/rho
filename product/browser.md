# browser

*(Low priority / backlog — the built-in browser is rarely used right now.)*

The browser runs locally on your own device (holding your logins, completely off remote hosts). Each open tab is a `Page` in `Places` (`Guest` surface).

## Pages & bookmarks

- **Open:** `f` hint label or click on any `http`/`https` link in a `Message` (non-web links echo `nothing opens <link>`), pick a `Bookmark` in `Places`, or run `open page` (`:open github.com/…`, assuming `https://` — or `http://` for loopback / dotless hostnames).
- **Title row & keys:** top-left title row shows `web › <page title>`. Opens in `Guest` `INS` (restored pages at startup open safely in `NOR`); `escape` drops to rho `NOR` (`space f`, `space u`, `tab`, `q`, `:`); `physical-escape` sends literal `escape` to the site; `ctrl-shift-;` opens Commands; `space-j` deals directly. Never takes card verdicts (`space d/m/s`).
- **Closing:** closing a page closes its tab; orphaned tabs close after 10 minutes. If a site closes its own tab, rho closes the page automatically — and if it was in view, returns to the previous place and echoes `page closed by its site: <title>`.
- **Bookmarks:** `bookmark page` / `remove bookmark` in `Commands`, synced sealed across paired devices. Opening a bookmark **reuses the tab that bookmark opened** (even after navigating inside it, e.g. switching Slack channels); `open page <url>` always opens a fresh tab.

## Decided & rejected

- **Decided (2026-11-30):** Auto-close pages when sites close their tab (echoing if in view); bookmark reuses its own tab even after navigation; dual-escape `Guest` model.
- **Rejected:** Dedicated browser escape chords (`ctrl-shift-f9/f10/f11`); matching bookmarks only by exact unchanged URL.

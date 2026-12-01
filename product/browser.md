# browser

The browser is inside the window. A page is a place like any other: it fills the window, and the window's own keys stay reachable. The browser runs on the user's device, because it holds their logins; remote host agents have no part in it (future on-device local LLM agents that may help drive the local browser are parked under `todo:` in `index.md`).

## concept Page
purpose: let the user read and use a web page without leaving the window.
principle: a message holds a link to a pull request; the user presses `f` on the thread to pick the link (or clicks it); the page fills the window in `Guest` `INS`; they read it, press `escape` to enter rho `NOR`, and press `space` then `f` + `enter` to flip right back to the thread.
sees: the page, filling the window below its top-left title row (`web ›` and the page's title), with `INS` while live and `NOR` when escaped.
does:
- open `f` (hint label) or click on a link in a `chat.Message`: open the link as a page; a link that is not a web address echoes that nothing opens it
- open page, from `window.Commands` (supports inline URL like `:open github.com/…`, or asks `page:` listing open pages by title, most recently visited first): open that page or web address (`https://` assumed); words that are no web address, such as `flaky clock test`, `tokio`, or `intranet/wiki`, open a Google search for them in a fresh tab, unless they are exactly the title of an open page, which then comes into view; open pages are also searchable in `window.Places`
- live input (`Guest` `INS`): type, click, and scroll go to the site as they are — rho adds no key layer of its own inside the page — and copy and paste and composed text from the input method work as in any browser; `escape` enters rho `NOR`; `physical-escape` sends literal `escape` to the page; `ctrl-shift-;` opens `window.Commands`; `space-j` / `space-shift-j` deal directly; `ctrl-alt-m` opens a fresh unsent `chat.Thread`
- normal (`NOR`): standard `window.Screen` keys (`space` leader for `f` places / `u` undo, `space-j` / `ctrl-j`, `tab` desk, `q` close page, `:` commands); `i` or clicking the page returns to `INS`

A page is never a dealable `deal.Card`; `space` never offers `done`, `mute`, or `snooze` for a page.

A link in a message is drawn underlined, in the accent colour. A page the window restores at start shows in `NOR`, so keys typed after a restart reach no site. Closing a page closes its tab. A page among the places (`window.Places`), including one the window restored at start, is never closed on its own. Any other tab, such as one the browser reopened on its own, is closed after ten minutes unseen. What the user types at `open page` is a web address only when it starts with `http://` or `https://`, is `localhost`, has a port (`intranet:8080`), is an IP address, or ends in a top-level domain (`example.com`, `a.b/c`); any other words, a single bare word too, open a Google search. An address with no scheme opens as `https://`, except a loopback address or a name with no dot, which open as `http://`; another scheme (`file:///…`) echoes `open page: "<typed>" is not a web address`. A typed address or a clicked link always opens a fresh tab, even when an open page's title spells it. With no browser installed, the echo line reads `page: no browser found`; while another rho window on the device holds the browser, `page: the browser is in use by another rho-gui`; any other failure says what went wrong, `page did not open: <reason>`.
rejected:
- a bundled Vim key layer injected into every page (hint links, scrolling, tab keys) · 2026-12-01 · it took the site's own keys in `INS`; `f` on a thread, `window.Places`, and `window.Commands` already reach pages
- dedicated `ctrl-shift-f9` / `ctrl-shift-f10` / `ctrl-shift-f11` bindings for back, forward, and close · 2026-11-26 · replaced by `window.raw places share one dual-escape model`

## flow Read and reply on a page
runs: 10 a day (estimate)
day: Answer the world.
when: a colleague has written in Slack under the user's own account
want: read what the colleague said and reply without leaving the window
so that: the colleague has their answer and the user can return to their previous work
steps:
1. the user opens Slack as a `Page` from a link, a `Bookmark` in `window.Places`, or `open page` in `window.Commands`.
2. the user reads the conversation.
3. the user writes and sends a reply in Slack's reply field.
4. the user presses `escape` to enter rho `NOR`, then `space` then `f` + `enter` to return to their previous place, `tab` for Desk, or `q` to close the page.
system: opens in `INS` so typing and clicks go to Slack immediately, keeps `escape` (rho `NOR`), `physical-escape` (page `escape`), `ctrl-shift-;` (`Commands`), and `space-j` (deal) available, and remembers where the user was.
user: which conversation to answer, and the reply.

## screen Page
answers: which page is this, and what does it say?
shows:
- the current `Page`, filling the reading area, including the site's links and reply fields
- the top-left title row with `web ›` and the page title, and true mode (`INS` or `NOR`) in the Top-Right Global Status Bar
states:
- empty: there is no `Page` screen until a page opens
- loading: the window shows the page as soon as the browser has it
- partial: the site can show what has loaded so far
- error: the site can show its own error; if the display cannot draw the page, the last screen stays in view and the echo reads `this display cannot draw a page`
- full: the current page is visible and takes the user's typing, clicks, and scrolls
keys:
- in `INS`: the site's keys; `escape` enters `NOR`; `physical-escape` sends literal `escape` to the site; `ctrl-shift-;` opens `window.Commands`; `space-j` / `space-shift-j` deal directly
- in `NOR`: standard `window.Screen` keys (`space` leader for `f` places / `u` undo, `space-j` / `ctrl-j`, `tab`, `q`, `:`); `i` or click returns to `INS`
starts: `Read and reply on a page`

## concept Bookmark
purpose: let the user return to a page by name, including a Slack page under their own account, from any paired device.
principle: the user bookmarks the Slack page they often need and reaches it by name in `window.Places` on every paired device.
sees: a saved page by name in `window.Places`.
does:
- bookmark page, from `window.Commands`: uses the open page or, with no page in view, asks `bookmark address:`, and saves it under the chosen name or page title (supports inline name)
- remove bookmark, from `window.Commands`: removes a saved bookmark (prompting which one, or offering the current page's bookmark first); echoes `no bookmarks` when none exist
- open: find the bookmark by name in `window.Places`; closing its tab does not remove it. While the tab it opened is open, the bookmark and the tab are one row there, under the bookmark's name (`bookmark · <address>`), ranked by the tab's visits, and the site's title finds it too; with the tab closed, the bookmark keeps a row of its own (`bookmark · <host>`)

Bookmarks sync across paired devices through the user's sealed ledger, the same way as verdicts and notes; see `hosts.Pair this device`.

## rule a tab closed in the browser closes its page
decided: 2026-11-30 · close the page automatically when its tab closes; if in view, return to previous place and echo
when a page's tab closes in the browser itself, such as a site closing its own window, then the page's screen closes too, wherever it is among the places, and the page leaves `window.Places`; if the page was in view, return to the previous place and echo `page closed by its site: <title>`.

## rule a bookmark reuses the tab it opened
decided: 2026-11-30 · reuse the tab that bookmark opened (even after navigation, e.g. Slack channels); `open page <url>` opens a fresh tab
when the user opens a `Bookmark` and the tab that bookmark opened is still alive (even if the user navigated inside it, such as switching Slack channels), then that page comes into view rather than opening a second tab; `open page <url>` always opens a fresh tab when wanted.

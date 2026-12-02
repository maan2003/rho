//! Browser pages as raw places (`browser.Page`): the one Chrome this
//! window runs ([`rho_browser::browser`]), showing the tab of the page in
//! view, with the user's keys, clicks and wheel sent to the site.
//!
//! Opened by the user a page is live (`INS`); restored at start it is not
//! ([`crate::place::use_live_when_opened`]). Live, every key the frame
//! passes goes to the site
//! by its physical position, and the physical `escape` reaches the site as
//! its `escape`. In `NOR` the window's keys work and `i` or a click on
//! the page gives the site the keys again.
//!
//! The browser runs on this device, not on a host: it holds the user's
//! logins. Its state is [`Browsing`], published at the root for every page
//! screen. Closing a page closes its tab; a tab neither shown nor among the
//! places is closed after [`rho_browser::pages::GRACE`]. The window going
//! away closes none: the pages it restores at start are still there.

mod view;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use blitz_traits::shell::ShellProvider;
use dioxus_native::CustomWidgetAttr;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_browser::bookmarks::{self, BookmarkId};
use rho_browser::browser::{Blocking, Browser, HANDOFF_ATTEMPTS, HANDOFF_PATIENCE, Work};
use rho_browser::pages::{GRACE, Pages};
use rho_browser::{
    PLACE, PageId, PageMetadata, Typed, bookmark_page, live_pages, page_heading, page_open_echo,
    recent_pages, title, typed_page, typed_url,
};
use rho_browser_wayland::{BrowserCursor, BrowserEvent};
use rho_dealer::{Address, Addressed as _};
use rho_gui_frame::{
    Answer, Behaviour, Command, Found, Frame, Heading, Keyed, Mode, Prompt, ScreenProps, Spelling,
    Target, use_frame, use_here, use_screen,
};
use url::Url;

pub static OPEN_PAGE: Spelling = Spelling {
    name: "open page",
    aliases: &[
        ("url", 9),
        ("web", 8),
        ("browse", 8),
        ("open", 7),
        ("go", 6),
        ("website", 7),
        ("link", 5),
    ],
    argument: Some("address or title"),
};

pub static BOOKMARK_PAGE: Spelling = Spelling {
    name: "bookmark page",
    aliases: &[("bookmark", 9), ("save page", 7), ("favorite", 6)],
    argument: Some("name"),
};

pub static COPY_PAGE_ADDRESS: Spelling = Spelling {
    name: "copy page address",
    aliases: &[
        ("copy url", 9),
        ("copy link", 8),
        ("copy address", 9),
        ("yank url", 6),
    ],
    argument: None,
};

pub static REMOVE_BOOKMARK: Spelling = Spelling {
    name: "remove bookmark",
    aliases: &[
        ("unbookmark", 9),
        ("delete bookmark", 8),
        ("forget bookmark", 6),
    ],
    argument: Some("name"),
};

/// A grace timer: dropping it cancels it, as [`Pages`] expects.
struct Timer(dioxus_vdom::Task);

impl Drop for Timer {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The browser and what every page screen shares, made once at the root.
#[derive(Clone)]
pub(crate) struct Browsing {
    frame: Frame,
    browser: Rc<RefCell<Browser>>,
    pages: Rc<RefCell<Pages<Timer>>>,
    /// Bumped on every word from the browser: what a page paints changed.
    heard: Signal<u64>,
    /// The extension's revision of the tabs' metadata, as last read.
    tabs: Signal<u64>,
    /// The window's clipboard, which Chrome's copies go to and its pastes
    /// come from.
    shell: Option<Arc<dyn ShellProvider>>,
}

/// Where the browser keeps its extension, lock and socket: one place for
/// every rho-gui on this machine, so two windows share the lock on the one
/// browser profile both drive, and the second says so instead of fighting
/// over it.
fn state_dir() -> Option<PathBuf> {
    Some(dirs::state_dir()?.join("rho"))
}

impl Browsing {
    /// Makes the browser, runs its work, and reads the tabs; at the root.
    pub(crate) fn new(frame: Frame) -> Self {
        let state_dir = state_dir().unwrap_or_else(std::env::temp_dir);
        let socket = state_dir.join("rho-browser.sock");
        let (browser, work) = Browser::new(state_dir, socket);
        let browsing = Self {
            frame,
            browser: Rc::new(RefCell::new(browser)),
            pages: Rc::new(RefCell::new(Pages::default())),
            // Owned by the root, where the work that writes them runs.
            heard: Signal::new_in_scope(0, ScopeId::ROOT),
            tabs: Signal::new_in_scope(
                rho_browser::native_host::page_metadata_revision(),
                ScopeId::ROOT,
            ),
            shell: try_consume_context::<Arc<dyn ShellProvider>>(),
        };
        dioxus_vdom::spawn_forever(browsing.clone().run(work));
        dioxus_vdom::spawn_forever(browsing.clone().read_tabs());
        browsing.retire_local_bookmarks();
        browsing
    }

    /// Bookmarks an older build kept on this device alone go into the
    /// ledger.
    fn retire_local_bookmarks(&self) {
        let db = self.frame.db();
        let attention = self.frame.attention();
        let Some(writes) = bookmarks::local::writes(&db, &attention.peek().marks) else {
            return;
        };
        self.frame.say(writes);
        dioxus_vdom::spawn_forever(async move { bookmarks::local::retire(&db).await });
    }

    fn sleep(&self, duration: std::time::Duration) -> impl Future<Output = ()> + use<> {
        // Made on the runtime: a tokio timer needs one to exist.
        let sleep = self
            .frame
            .runtime()
            .spawn(async move { tokio::time::sleep(duration).await });
        async move {
            let _ = sleep.await;
        }
    }

    /// Runs `blocking` off the window's thread.
    fn block<T, F>(&self, blocking: F) -> impl Future<Output = anyhow::Result<T>> + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    {
        let job = self.frame.runtime().spawn_blocking(blocking);
        async move { job.await.map_err(anyhow::Error::from)? }
    }

    /// The browser's work: its events, the extension's focus requests, and
    /// the watches on handoffs, each answering back into the browser.
    async fn run(self, work: async_channel::Receiver<Work>) {
        let mut running =
            futures::stream::FuturesUnordered::<std::pin::Pin<Box<dyn Future<Output = ()>>>>::new();
        loop {
            let next = {
                let recv = std::pin::pin!(work.recv());
                let done = std::pin::pin!(async {
                    if running.is_empty() {
                        std::future::pending::<()>().await;
                    }
                    running.next().await;
                });
                match futures::future::select(recv, done).await {
                    futures::future::Either::Left((next, _)) => Some(next),
                    futures::future::Either::Right(_) => None,
                }
            };
            let work = match next {
                Some(Ok(work)) => work,
                Some(Err(_)) => return,
                None => continue,
            };
            running.push(match work {
                Work::Hear { run, events } => {
                    let this = self.clone();
                    Box::pin(async move {
                        while let Ok(event) = events.recv().await {
                            if let BrowserEvent::Copied(text) = &event
                                && let Some(shell) = &this.shell
                                && shell.set_clipboard_text(text.to_string()).is_err()
                            {
                                tracing::warn!("the window's clipboard took no copy");
                            }
                            let ended = this.browser.borrow_mut().heard(run, event);
                            let mut heard = this.heard;
                            heard += 1;
                            if ended {
                                break;
                            }
                        }
                    })
                }
                Work::Focus { request, done } => {
                    let this = self.clone();
                    Box::pin(async move {
                        let result = this
                            .block(move || futures::executor::block_on(request))
                            .await;
                        this.browser.borrow_mut().focused(done, result);
                        let mut heard = this.heard;
                        heard += 1;
                    })
                }
                Work::Watch { run, generation } => {
                    let this = self.clone();
                    Box::pin(async move {
                        for attempt in 1..=HANDOFF_ATTEMPTS {
                            this.sleep(HANDOFF_PATIENCE).await;
                            if this.browser.borrow_mut().stalled(run, generation, attempt) {
                                break;
                            }
                        }
                    })
                }
            });
        }
    }

    /// Reads the extension's word on the tabs whenever it changes.
    async fn read_tabs(self) {
        loop {
            rho_browser::native_host::page_metadata_changed().await;
            let revision = rho_browser::native_host::page_metadata_revision();
            if revision == *self.tabs.peek() {
                continue;
            }
            let mut tabs = self.tabs;
            tabs.set(revision);
            self.tabs_moved();
        }
    }

    /// The browser's tabs changed: what nothing shows and no place holds
    /// starts its grace period, and a place whose tab is gone goes with
    /// it.
    fn tabs_moved(&self) {
        let live: HashMap<PageId, String> = live_pages()
            .into_iter()
            .map(|(id, _)| (id, title(id)))
            .collect();
        let placed: HashSet<PageId> = self
            .frame
            .recent()
            .iter()
            .filter_map(PageId::from_address)
            .collect();
        let moved = self.pages.borrow_mut().live(live, &placed);
        for page in moved.start {
            self.start_grace(page);
        }
        for (page, name) in moved.gone {
            tab_gone(self.frame, page, &name);
        }
    }

    fn start_grace(&self, page: PageId) {
        tracing::info!(page_id = %page, after = ?GRACE, "closing a page nothing shows");
        let this = self.clone();
        let timer = dioxus_vdom::spawn_forever(async move {
            this.sleep(GRACE).await;
            if !this.pages.borrow_mut().fired(page) {
                return;
            }
            tracing::info!(page_id = %page, "closing a page nothing showed for its grace period");
            this.close_tab(page);
        });
        self.pages.borrow_mut().closing(page, Timer(timer));
    }

    fn close_tab(&self, page: PageId) {
        let Some(close) = self.browser.borrow_mut().close_page(page) else {
            return;
        };
        let close: Blocking<()> = close;
        let job = self.block(move || futures::executor::block_on(close));
        dioxus_vdom::spawn_forever(async move {
            if let Err(error) = job.await {
                tracing::warn!(page_id = %page, error = format!("{error:#}"), "a tab did not close");
            }
        });
    }

    /// A screen shows `page` (it opened, or the user came back to it).
    fn shown(&self, page: PageId) -> bool {
        self.pages.borrow_mut().show(page);
        match self.browser.borrow_mut().show(page) {
            Ok(()) => true,
            Err(error) => {
                self.cannot_open(error);
                false
            }
        }
    }

    /// The screen over `page` went. Its tab closes only when the user
    /// closed the page: a screen also goes when the window does, or when
    /// the page falls behind the places the frame keeps, and either way
    /// the page is still one of the user's places.
    fn hidden(&self, page: PageId) {
        self.browser.borrow_mut().hide(page);
        if self.frame.recent().contains(&page.address()) {
            return;
        }
        if self.pages.borrow_mut().hide(page) {
            self.close_tab(page);
        }
    }

    /// Opens a new tab at `url` and shows it; the tab remembers the
    /// `bookmark` that opened it, when one did.
    pub(crate) fn open_url(&self, url: &Url, bookmark: Option<BookmarkId>) {
        let create = match self
            .browser
            .borrow_mut()
            .create_page(url.to_string(), bookmark)
        {
            Ok(create) => create,
            Err(error) => return self.cannot_open(error),
        };
        let this = self.clone();
        let job = self.block(create);
        dioxus_vdom::spawn_forever(async move {
            match job.await {
                Ok(record) => this.frame.open(record.id.address()),
                Err(error) => this.cannot_open(error),
            }
        });
    }

    /// The echo answers in the user's words; diagnostics go to the log.
    fn cannot_open(&self, error: anyhow::Error) {
        tracing::error!(error = format!("{error:#}"), "a page does not open");
        self.frame.echo(page_open_echo(&error));
    }

    /// Opens a new page at the address typed, else the page the browser
    /// has open by the title typed, else a new one searching the web for
    /// the words ([`typed_page`]).
    fn open_typed(&self, typed: &str) {
        let typed = typed.trim();
        if typed.is_empty() {
            return;
        }
        match typed_page(typed, &recent_pages()) {
            Typed::Page(page) => self.frame.open(page.address()),
            Typed::Fresh(url) => self.open_url(&url, None),
            Typed::Nothing => self
                .frame
                .echo(format!("open page: {typed:?} is not a web address")),
        }
    }

    /// `page:` asks for a page: one the browser has open, by its title,
    /// most recent first, or a new one at what is typed.
    fn ask_page(&self) {
        let this = self.clone();
        self.frame.ask(Prompt::new(
            "page:",
            |line| {
                let needle = line.trim().to_lowercase();
                recent_pages()
                    .into_iter()
                    .filter(|(page, metadata)| {
                        title(*page).to_lowercase().contains(&needle)
                            || metadata.url.to_lowercase().contains(&needle)
                    })
                    .map(|(page, metadata)| Answer {
                        text: title(page),
                        word: metadata.url,
                        keys: String::new(),
                        key: page.address().key().to_owned(),
                        ..Default::default()
                    })
                    .collect()
            },
            move |frame, line, answer| match answer.and_then(|answer| Address::parse(&answer.key)) {
                Some(page) => frame.open(page),
                None => this.open_typed(&line),
            },
        ));
    }

    /// A bookmark chosen in `Places`: the tab it opened, while that lives,
    /// or a new one at its address.
    pub(crate) fn visit(&self, id: BookmarkId) {
        let attention = self.frame.attention();
        let Some(bookmark) = bookmarks::get(&attention.peek().marks, id) else {
            return self.frame.echo("no such bookmark");
        };
        match bookmark_page(&recent_pages(), id) {
            Some(page) => self.frame.open(page.address()),
            None => self.open_url(&bookmark.url, Some(id)),
        }
    }

    /// The pages' commands, given the screen in view.
    pub(crate) fn commands(&self, frame: Frame) -> Vec<Command> {
        let here = frame
            .here()
            .as_ref()
            .and_then(PageId::from_address)
            .and_then(|page| Some((page, rho_browser::native_host::page_metadata(page)?)))
            .and_then(|(page, meta)| Some((title(page), bookmarks::page_url(&meta.url)?)));
        let current = here.as_ref().map(|(_, url)| url.clone());
        let in_view = frame.here().as_ref().and_then(PageId::from_address);
        let target = match &here {
            Some((title, _)) => Target::Here(title.clone()),
            None => Target::Shown("asks for an address".to_owned()),
        };
        let open = self.clone();
        vec![
            Command::new(&OPEN_PAGE, move |_, _, typed| match typed {
                Some(typed) => open.open_typed(&typed),
                None => open.ask_page(),
            }),
            Command::new(&BOOKMARK_PAGE, move |frame, _, name| match here.clone() {
                Some((title, url)) => bookmark(frame, url, title, name),
                None => ask_bookmark_address(frame, name),
            })
            .target(target),
            Command::new(&REMOVE_BOOKMARK, move |frame, _, name| {
                remove_bookmark(frame, current.clone(), name)
            }),
        ]
        .into_iter()
        .chain(in_view.map(|page| {
            let shell = self.shell.clone();
            Command::new(&COPY_PAGE_ADDRESS, move |frame, _, _| {
                copy_address(frame, shell.as_ref(), page)
            })
            .target(Target::Here(title(page)))
        }))
        .collect()
    }

    /// The open pages and the bookmarks, for `Places`.
    pub(crate) fn find(&self) -> Vec<Found> {
        // Read so `Places` follows the tabs.
        let _ = self.tabs.read();
        let attention = self.frame.attention();
        let named = bookmarks::named(&attention.peek().marks);
        places(recent_pages(), named)
    }
}

/// The rows of `Places` for the open `pages` (most recent first) and the
/// `named` bookmarks. A bookmark whose tab is open is one row: the tab's,
/// which the window's history and the tab's last visit order, under the
/// bookmark's name, the site's title still finding it. Choosing it brings
/// that tab, as choosing the bookmark would (`browser.a bookmark reuses the
/// tab it opened`).
fn places(pages: Vec<(PageId, PageMetadata)>, named: Vec<bookmarks::Bookmark>) -> Vec<Found> {
    let (open, closed): (Vec<_>, Vec<_>) = named
        .into_iter()
        .map(|bookmark| (bookmark_page(&pages, bookmark.id), bookmark))
        .partition(|(page, _)| page.is_some());
    let mut open: std::collections::HashMap<PageId, bookmarks::Bookmark> = open
        .into_iter()
        .filter_map(|(page, bookmark)| Some((page?, bookmark)))
        .collect();
    pages
        .into_iter()
        .map(|(id, metadata)| {
            let (title, description, also) = match open.remove(&id) {
                Some(bookmark) => (
                    bookmark.title,
                    format!("bookmark · {}", metadata.url),
                    vec![title(id)],
                ),
                None => (title(id), format!("{PLACE} · {}", metadata.url), Vec::new()),
            };
            Found {
                address: id.address(),
                title,
                description,
                thread: None,
                recency: metadata.last_accessed_ms,
                also,
            }
        })
        .chain(closed.into_iter().map(|(_, bookmark)| Found {
            address: bookmark.id.address(),
            title: bookmark.title,
            description: format!("bookmark · {}", bookmark.url.host_str().unwrap_or_default()),
            thread: None,
            recency: 0,
            also: Vec::new(),
        }))
        .collect()
}

/// A page's tab is gone from the browser. Its place goes wherever it is
/// among the places (`browser.a tab closed in the browser closes its
/// page`), and one in view gives the window back to the place before it
/// and says why. A page the user closed has left the places already, so
/// its tab going says nothing.
fn tab_gone(frame: Frame, page: PageId, name: &str) {
    let address = page.address();
    let in_view = frame.recent().first() == Some(&address);
    frame.close_place(&address);
    if in_view {
        frame.echo(format!("page closed by its site: {name}"));
    }
}

/// Bookmarks `url` as `name` when one was typed with the command, else
/// asks for one, `title` offered.
fn bookmark(frame: Frame, url: Url, title: String, name: Option<String>) {
    match name {
        Some(name) => save_bookmark(frame, &url, &name),
        None => ask_bookmark_name(frame, url, title),
    }
}

/// `bookmark page` with no page in view asks for the address, typed as
/// at `page:`; the name follows, its host offered.
fn ask_bookmark_address(frame: Frame, name: Option<String>) {
    frame.ask(Prompt::new(
        "bookmark address:",
        |_| Vec::new(),
        move |frame, line, _| {
            let typed = line.trim();
            if typed.is_empty() {
                return;
            }
            let Some(url) = typed_url(typed).and_then(|url| bookmarks::page_url(url.as_str()))
            else {
                return frame.echo(format!("bookmark page: {typed:?} is not a web address"));
            };
            let title = url
                .host_str()
                .map_or_else(|| url.to_string(), str::to_owned);
            bookmark(frame, url, title, name.clone());
        },
    ));
}

/// `bookmark page:` asks for a name, the page's title offered.
fn ask_bookmark_name(frame: Frame, url: Url, title: String) {
    frame.ask(Prompt::new(
        "bookmark as:",
        move |line| {
            line.trim()
                .is_empty()
                .then(|| Answer {
                    text: title.clone(),
                    word: String::new(),
                    keys: String::new(),
                    key: title.clone(),
                    ..Default::default()
                })
                .into_iter()
                .collect()
        },
        move |frame, line, answer| {
            let name = answer.map_or(line, |answer| answer.text);
            save_bookmark(frame, &url, &name);
        },
    ));
}

/// Bookmarks `url` as `name`, its words as typed with single spaces.
fn save_bookmark(frame: Frame, url: &Url, name: &str) {
    let title = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return;
    }
    frame.say(vec![bookmarks::save(&title, url)]);
    frame.echo(format!("bookmarked: {title}"));
}

/// `remove bookmark:` asks which bookmark goes, the page in view's own
/// first, unless `named` says.
fn remove_bookmark(frame: Frame, current: Option<Url>, named: Option<String>) {
    let attention = frame.attention();
    let kept = bookmarks::removable(&attention.peek().marks, current.as_ref());
    if kept.is_empty() {
        return frame.echo("no bookmarks");
    }
    if let Some(named) = named {
        return remove_named(frame, &kept, &named);
    }
    let offered = kept.clone();
    frame.ask(Prompt::new(
        "remove bookmark:",
        move |line| {
            let needle = line.trim().to_lowercase();
            offered
                .iter()
                .filter(|kept| {
                    kept.title.to_lowercase().contains(&needle)
                        || kept.url.as_str().to_lowercase().contains(&needle)
                })
                .map(|kept| Answer {
                    text: kept.title.clone(),
                    word: kept.url.to_string(),
                    keys: String::new(),
                    key: kept.title.clone(),
                    ..Default::default()
                })
                .collect()
        },
        move |frame, line, answer| {
            let name = answer.map_or(line, |answer| answer.text);
            remove_named(frame, &kept, &name);
        },
    ));
}

fn remove_named(frame: Frame, kept: &[bookmarks::Bookmark], name: &str) {
    let name = name.trim();
    let Some(gone) = kept.iter().find(|kept| kept.title == name) else {
        return frame.echo(format!("remove bookmark: no bookmark called {name:?}"));
    };
    frame.say(vec![bookmarks::remove(gone.id)]);
    frame.echo(format!("removed bookmark: {}", gone.title));
}

/// What a page is called on its screen and in the echo:
/// `web › <host> · <title>`.
pub(crate) fn heading(page: PageId) -> String {
    page_heading(page)
}

/// Puts the address `page` is at on the clipboard (`copy page address`,
/// `y` in `NOR`), the whole of it in the echo.
fn copy_address(frame: Frame, shell: Option<&Arc<dyn ShellProvider>>, page: PageId) {
    let Some(url) = rho_browser::native_host::page_metadata(page).map(|meta| meta.url) else {
        return frame.echo("copy page address: the page has no address yet");
    };
    let copied = shell.is_some_and(|shell| shell.set_clipboard_text(url.clone()).is_ok());
    frame.echo(match copied {
        true => format!("copied: {url}"),
        false => format!("copy page address: the clipboard took nothing · {url}"),
    });
}

/// The CSS cursor for the one Chrome shows.
fn css_cursor(cursor: BrowserCursor) -> &'static str {
    match cursor {
        BrowserCursor::Arrow => "default",
        BrowserCursor::IBeam => "text",
        BrowserCursor::Crosshair => "crosshair",
        BrowserCursor::ClosedHand => "grabbing",
        BrowserCursor::OpenHand => "grab",
        BrowserCursor::PointingHand => "pointer",
        BrowserCursor::ResizeLeft => "w-resize",
        BrowserCursor::ResizeRight => "e-resize",
        BrowserCursor::ResizeLeftRight => "ew-resize",
        BrowserCursor::ResizeUp => "n-resize",
        BrowserCursor::ResizeDown => "s-resize",
        BrowserCursor::ResizeUpDown => "ns-resize",
        BrowserCursor::ResizeUpLeftDownRight => "nwse-resize",
        BrowserCursor::ResizeUpRightDownLeft => "nesw-resize",
        BrowserCursor::ResizeColumn => "col-resize",
        BrowserCursor::ResizeRow => "row-resize",
        BrowserCursor::VerticalText => "vertical-text",
        BrowserCursor::NotAllowed => "not-allowed",
        BrowserCursor::DragLink => "alias",
        BrowserCursor::DragCopy => "copy",
        BrowserCursor::ContextMenu => "context-menu",
    }
}

/// The screen for `page:<id>`.
#[allow(non_snake_case)]
pub fn PageScreen(props: ScreenProps) -> Element {
    let frame = use_frame();
    let page = PageId::from_address(&props.address);
    let browsing = frame.published::<Browsing>();
    match (page, browsing) {
        (Some(page), Some(browsing)) => {
            rsx! { PagePlace { page: PageKey(page), browsing: BrowsingKey(browsing) } }
        }
        _ => rsx! { div { class: "raw-note", "{props.address} is not a page" } },
    }
}

/// A page id as a prop.
#[derive(Clone, Copy, PartialEq)]
struct PageKey(PageId);

/// The browser as a prop, compared by nothing: there is one.
#[derive(Clone)]
struct BrowsingKey(Browsing);

impl PartialEq for BrowsingKey {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[component]
fn PagePlace(page: PageKey, browsing: BrowsingKey) -> Element {
    let PageKey(page) = page;
    let BrowsingKey(browsing) = browsing;
    let mode = use_here().mode;
    let heard = browsing.heard;
    let tabs = browsing.tabs;

    let here = use_screen({
        let browsing = browsing.clone();
        move || {
            let browsing = browsing.clone();
            Behaviour::new().live().keys(move |event, keys_mode| {
                let key = event.key();
                match keys_mode {
                    // The physical `escape`: a literal `escape` for the
                    // site. Every other key the window leaves reaches the
                    // view, which sends it.
                    Mode::Insert => {
                        if key != Key::Named(rho_gui_frame::keys::os::PHYSICAL_ESCAPE) {
                            return Keyed::Passed;
                        }
                        let browser = browsing.browser.borrow();
                        if browser.key(page, crate::keys::ESCAPE, true) {
                            browser.key(page, crate::keys::ESCAPE, false);
                        }
                        Keyed::Handled
                    }
                    // Only a thread's mock types in `MOCK`.
                    Mode::Mock => Keyed::Passed,
                    Mode::Normal => {
                        let plain = !event.modifiers().ctrl() && !event.modifiers().alt();
                        if plain && key == Key::Character("i".into()) {
                            let mut mode = mode;
                            mode.set(Mode::Insert);
                            return Keyed::Handled;
                        }
                        if plain && key == Key::Character("y".into()) {
                            copy_address(browsing.frame, browsing.shell.as_ref(), page);
                            return Keyed::Handled;
                        }
                        Keyed::Passed
                    }
                }
            })
        }
    });

    // The input the site holds from this screen, and the widget painting
    // it, made once; the screen closing closes the tab.
    let guest_input = use_hook(|| Rc::new(RefCell::new(view::Guest::new(page))));
    let view = use_hook({
        let browsing = browsing.clone();
        let guest_input = guest_input.clone();
        move || CustomWidgetAttr::new(view::View::new(browsing, guest_input, mode))
    });
    use_drop({
        let browsing = browsing.clone();
        move || browsing.hidden(page)
    });
    // Shown, the page takes the window; a browser that cannot start
    // closes the screen, as there is nothing to show. Opened by the user,
    // it is live once it shows.
    let mut showing = use_signal(|| false);
    use_effect({
        let browsing = browsing.clone();
        move || {
            if here.shown() {
                if browsing.shown(page) {
                    showing.set(true);
                } else {
                    browsing.frame.close_place(&page.address());
                }
            }
        }
    });
    let attached = use_memo(move || *showing.read());
    crate::place::use_live_when_opened(here, attached);
    // Escaped, the site holds no key of the user's: a key released in
    // `NOR` never reaches it.
    use_effect({
        let browsing = browsing.clone();
        move || {
            if mode() == Mode::Normal {
                guest_input
                    .borrow_mut()
                    .release_keys(&browsing.browser.borrow());
            }
        }
    });
    let mut guest = use_signal(|| None::<Rc<MountedData>>);
    use_effect(move || {
        if here.shown()
            && mode() == Mode::Insert
            && let Some(guest) = guest()
        {
            spawn(async move {
                let _ = guest.set_focus(true).await;
            });
        }
    });

    let status = use_memo({
        let browsing = browsing.clone();
        move || {
            heard();
            browsing.browser.borrow().status(page)
        }
    });
    let cursor = use_memo({
        let browsing = browsing.clone();
        move || {
            heard();
            css_cursor(browsing.browser.borrow().cursor(page))
        }
    });
    // Where the page really is leads: `web › <host> · <title>`.
    let name = use_memo(move || {
        tabs();
        heading(page)
    });
    rsx! {
        div { class: "raw",
            Heading { title: name() }
            div { class: "raw-surface",
                object {
                    class: "raw-guest",
                    style: "cursor: {cursor}",
                    tabindex: 0,
                    onmounted: move |event: MountedEvent| guest.set(Some(event.data())),
                    "data": view.clone(),
                    "data-generation": "{heard}",
                }
                if let Some(status) = status() {
                    div { class: "raw-page-status", "{status}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! A tab closing in the browser, as the window meets it: a stand-in
    //! system owns the pages and a thread, so no browser runs.

    use std::rc::Rc;

    use rho_gui_frame::{DESK, Font, Frame, FrameView, Line, Start, System, Theme, use_frame_root};

    use super::*;

    struct StandIn;

    impl System for StandIn {
        fn kinds(&self) -> &'static [&'static str] {
            &["stand-in", PageId::KIND]
        }

        fn screen(&self, _address: &Address) -> Option<Component<ScreenProps>> {
            Some(Blank)
        }
    }

    #[allow(non_snake_case)]
    fn Blank(props: ScreenProps) -> Element {
        rsx! { "{props.address.rest()}" }
    }

    struct NoLine;

    impl Line for NoLine {
        fn text(&self) -> String {
            String::new()
        }

        fn start(&self, _text: &str) {}

        fn key(&self, _key: &KeyboardData) -> bool {
            false
        }

        fn view(&self) -> Element {
            rsx! {}
        }
    }

    fn window() -> Element {
        use_frame_root(NoLine, || {
            let db = rho_db::RhoDb::in_memory();
            Start {
                attention: rho_ledger::attention::Attention::open(db.clone()),
                db,
                runtime: tokio::runtime::Handle::current(),
                systems: vec![|_| Rc::new(StandIn)],
                hosts: Vec::new(),
                first: Address::new(DESK, ""),
                font: Font {
                    family: "Rho Font".to_owned(),
                    weight: 400,
                },
                theme: Theme::OkSolarP3,
            }
        });
        rsx! { FrameView {} }
    }

    /// The window drawn once, and what `act` made of its frame.
    fn with_window(act: impl FnOnce(&mut dyn FnMut(&mut dyn FnMut(Frame)))) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let _entered = runtime.enter();
        let mut dom = VirtualDom::new(window);
        dom.rebuild_in_place();
        let frame: Frame = dom.in_scope(ScopeId::APP, consume_context);
        act(&mut |step| {
            dom.in_scope(ScopeId::APP, || step(frame));
            dom.render_immediate_to_vec();
        });
    }

    fn page() -> PageId {
        "00000000-0000-4000-8000-000000000001".parse().unwrap()
    }

    /// The page in view closed by its site: the window is back on the
    /// thread the user came from, and says why.
    #[test]
    fn a_page_closed_in_view_returns_to_the_place_before_it() {
        let thread = Address::new("stand-in", "thread");
        with_window(|act| {
            act(&mut |frame| {
                frame.open(thread.clone());
                frame.open(page().address());
            });
            act(&mut |frame| tab_gone(frame, page(), "Slack | general"));
            act(&mut |frame| {
                assert_eq!(frame.here(), Some(thread.clone()));
                assert!(!frame.recent().contains(&page().address()));
                assert_eq!(
                    frame.echo_line().as_deref(),
                    Some("page closed by its site: Slack | general")
                );
            });
        });
    }

    /// A page behind the one in view closed by its site: it leaves the
    /// places, and the screen in view, and the echo, stay as they were.
    #[test]
    fn a_page_closed_out_of_view_leaves_the_places_quietly() {
        let (thread, other) = (
            Address::new("stand-in", "thread"),
            Address::new("stand-in", "other"),
        );
        with_window(|act| {
            act(&mut |frame| {
                frame.open(other.clone());
                frame.open(page().address());
                frame.open(thread.clone());
            });
            act(&mut |frame| tab_gone(frame, page(), "Slack | general"));
            act(&mut |frame| {
                assert_eq!(frame.here(), Some(thread.clone()));
                assert_eq!(frame.recent()[..2], [thread.clone(), other.clone()]);
                assert!(!frame.recent().contains(&page().address()));
                assert_eq!(frame.echo_line(), None);
            });
        });
    }

    /// A bookmark whose tab is open is one row in `Places`, the tab's, under
    /// the bookmark's name and as recent as the tab; a bookmark whose tab
    /// is closed keeps its own row.
    #[test]
    fn a_bookmark_and_its_open_tab_are_one_place() {
        let bookmark = |title: &str, url: &str| {
            let url = Url::parse(url).unwrap();
            bookmarks::Bookmark {
                id: BookmarkId::of(&url),
                title: title.to_owned(),
                url,
            }
        };
        let (slack, docs) = (
            bookmark("slack", "https://app.slack.com/client/T1"),
            bookmark("tokio docs", "https://docs.rs/tokio"),
        );
        let tab = |n: u64, url: &str, bookmark: Option<BookmarkId>, last_accessed_ms| {
            let metadata = PageMetadata {
                title: String::new(),
                url: url.to_owned(),
                opened_from: None,
                bookmark,
                last_accessed_ms,
            };
            let id = format!("00000000-0000-4000-8000-{n:012}").parse().unwrap();
            (id, metadata)
        };
        let pages = vec![
            tab(1, "https://app.slack.com/client/T1/C9", Some(slack.id), 300),
            // At the bookmark's address, opened by hand: not its tab.
            tab(2, "https://docs.rs/tokio", None, 200),
        ];
        let rows = places(pages.clone(), vec![slack.clone(), docs.clone()]);
        let rows: Vec<_> = rows
            .iter()
            .map(|found| (found.address.clone(), found.title.as_str(), found.recency))
            .collect();
        assert_eq!(
            rows,
            [
                (pages[0].0.address(), "slack", 300),
                (pages[1].0.address(), "page", 200),
                (docs.id.address(), "tokio docs", 0),
            ]
        );
    }
}

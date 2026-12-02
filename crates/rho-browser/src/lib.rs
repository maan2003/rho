//! Native web-page resources for rho.
//!
//! The bundled extension owns client-local page identity and persistence; this
//! crate owns browser runtime integration: the browser a window drives
//! ([`browser`]), and the pages' bookmarks and the timers that close
//! unshown tabs. The browser runs in the GUI process; the agent host knows
//! nothing of it.

#![cfg(target_os = "linux")]

pub mod bookmarks;
pub mod browser;
mod handoff;
pub mod native_host;
pub mod pages;
mod runtime;
mod store;

pub use handoff::{
    HandoffEvent, InputReplayState, QueuedInput, QueuedInputEvent, snapshot_handoff_events,
};
pub use native_host::{
    ExtensionCommandStats, PageMetadata, TabStateEvent, snapshot_extension_command_stats,
    snapshot_tab_state_events,
};
pub use rho_browser_wayland::{
    BrowserTiming, BrowserTimingKind, ExtensionFrameStats, record_browser_timing,
    snapshot_browser_timings, snapshot_extension_frame_stats,
};
pub use runtime::{BrowserInUse, CannotDraw, NoBrowser};
pub use store::{PageId, PageRecord};
use url::Url;

use crate::bookmarks::BookmarkId;

/// What a page is called while the browser has it open: its title, or the
/// host it is on.
pub fn live_page_name(id: PageId) -> Option<String> {
    page_name(&native_host::page_metadata(id)?)
}

/// What a tab the browser said this of is called: its title, or the host
/// it is on.
fn page_name(metadata: &PageMetadata) -> Option<String> {
    page_title(metadata).or_else(|| {
        url::Url::parse(&metadata.url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
    })
}

/// The title the site gave its tab, on one line, when it gave one.
fn page_title(metadata: &PageMetadata) -> Option<String> {
    let title = metadata
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .take(80)
        .collect::<String>();
    (!title.is_empty()).then_some(title)
}

/// Every tab the browser has open.
pub fn live_pages() -> Vec<(PageId, PageMetadata)> {
    native_host::page_metadata_entries()
}

/// Why a page did not open, for the echo line: in the user's words for
/// what they can act on, else what went wrong, without the causes under
/// it, which the log keeps.
pub fn page_open_echo(error: &anyhow::Error) -> String {
    if error.is::<CannotDraw>() {
        "this display cannot draw a page".to_owned()
    } else if error.is::<NoBrowser>() {
        "page: no browser found".to_owned()
    } else if error.is::<BrowserInUse>() {
        format!("page: {BrowserInUse}")
    } else {
        format!("page did not open: {error}")
    }
}

/// Where a page is, before its title: `web › …`.
pub const PLACE: &str = "web";

/// What a page's title row and the echo call it: `web › <host> · <title>`,
/// the host its address is on first, so a page the user is logged in to
/// always shows where it really is; `web › page` before the browser has
/// said.
pub fn page_heading(page: PageId) -> String {
    heading_of(native_host::page_metadata(page).as_ref())
}

fn heading_of(metadata: Option<&PageMetadata>) -> String {
    let host = metadata.and_then(|metadata| {
        let url = url::Url::parse(&metadata.url).ok()?;
        let host = url.host_str()?.to_owned();
        Some(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        })
    });
    let title = metadata.and_then(page_title);
    let named = match (host, title) {
        (Some(host), Some(title)) => format!("{host} · {title}"),
        (Some(host), None) => host,
        (None, Some(title)) => title,
        (None, None) => "page".to_owned(),
    };
    format!("{PLACE} › {named}")
}

/// What a page is called: its title while the browser has it, or its
/// host, or nothing better than "page" before the browser has said.
pub fn title(page: PageId) -> String {
    live_page_name(page).unwrap_or_else(|| "page".to_owned())
}

/// Every page the browser has open, the one the reader was on last first.
pub fn recent_pages() -> Vec<(PageId, PageMetadata)> {
    let mut pages = live_pages();
    pages.sort_by_key(|(page, metadata)| (std::cmp::Reverse(metadata.last_accessed_ms), *page));
    pages
}

/// The tab `bookmark` opened, while it lives, among `pages` (most recent
/// first): wherever the reader went in it since, it is the bookmark's
/// (`browser.a bookmark reuses the tab it opened`). A tab opened at the
/// same address by other means is not.
pub fn bookmark_page(pages: &[(PageId, PageMetadata)], bookmark: BookmarkId) -> Option<PageId> {
    pages
        .iter()
        .find(|(_, metadata)| metadata.bookmark == Some(bookmark))
        .map(|(page, _)| *page)
}

/// What `open page` opens for the words typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    /// The open page called exactly that.
    Page(PageId),
    /// A fresh tab at that address, whatever tab is already there: the
    /// address typed, or a web search for the words.
    Fresh(Url),
    /// An address with a scheme the web does not speak.
    Nothing,
}

/// What `open page` opens for `typed` among `pages` (most recent first):
/// a fresh tab at the address typed, whatever tab the site titled so (a
/// link is an address, and never lands on a tab whose title spells it);
/// else the open page the site titled so; else a fresh tab searching the
/// web for the words. An address always opens a fresh tab (`browser.a
/// bookmark reuses the tab it opened`).
pub fn typed_page(typed: &str, pages: &[(PageId, PageMetadata)]) -> Typed {
    if let Some(url) = typed_url(typed) {
        return Typed::Fresh(url);
    }
    if typed.contains("://") {
        return Typed::Nothing;
    }
    match pages
        .iter()
        .find(|(_, metadata)| page_title(metadata).as_deref() == Some(typed))
    {
        Some((page, _)) => Typed::Page(*page),
        None => Typed::Fresh(search_url(typed)),
    }
}

/// A Google web search for `words`.
pub fn search_url(words: &str) -> Url {
    let mut url = Url::parse("https://www.google.com/search").expect("a web address");
    url.query_pairs_mut().append_pair("q", words);
    url
}

/// What the user typed at `page:` as a web address, when it is one: with a
/// scheme the web speaks (`http://x`), or with none, a host that is
/// `localhost`, a name with a top-level domain (`example.com`, `a.b/c`), an
/// IP address, or any of those with a port (`intranet:8080`). Other words,
/// a bare word too, are none. With no scheme named, `https://`, except for
/// a host that is this machine or has no dot in its name (`127.0.0.1:8080`,
/// `localhost:3000`): those are local servers, which rarely speak TLS, so
/// `http://`.
pub fn typed_url(input: &str) -> Option<Url> {
    if input.contains("://") {
        let url = Url::parse(input).ok()?;
        return matches!(url.scheme(), "http" | "https").then_some(url);
    }
    let mut url = Url::parse(&format!("https://{input}")).ok()?;
    // The host and port as typed: the parsed host may read a number as an
    // IPv4 address and drops a default port.
    let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = match authority.strip_prefix('[') {
        Some(bracketed) => (bracketed.split(']').next().unwrap_or_default(), None),
        None => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    let ported =
        port.is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    let (addressed, local) = match url.host()? {
        url::Host::Domain(name) => {
            let tld = name
                .trim_end_matches('.')
                .rsplit('.')
                .next()
                .unwrap_or_default();
            // Punycode spells a TLD in other scripts.
            let named = name.contains('.')
                && (tld.starts_with("xn--")
                    || !tld.is_empty() && tld.chars().all(char::is_alphabetic));
            (named || name == "localhost", !name.contains('.'))
        }
        url::Host::Ipv4(address) => (host.split('.').count() == 4, address.is_loopback()),
        url::Host::Ipv6(address) => (true, address.is_loopback()),
    };
    if !(addressed || ported) {
        return None;
    }
    if local {
        url.set_scheme("http").expect("https becomes http");
    }
    Some(url)
}

#[cfg(test)]
mod page_name_tests {
    use rho_dealer::{Address, Addressed as _};
    use serde_json::json;

    use super::*;

    #[test]
    fn live_name_prefers_title_then_url_host() {
        let titled: PageId = "web-00000000-0000-4000-8000-000000000101".parse().unwrap();
        native_host::record_page_metadata(&json!({
            "event": "page-metadata",
            "page_id": titled.to_string(),
            "title": "Live title",
            "url": "https://fallback.example/path",
        }));
        assert_eq!(live_page_name(titled).as_deref(), Some("Live title"));

        let untitled: PageId = "web-00000000-0000-4000-8000-000000000102".parse().unwrap();
        native_host::record_page_metadata(&json!({
            "event": "page-metadata",
            "page_id": untitled.to_string(),
            "title": "",
            "url": "https://fallback.example/path",
        }));
        assert_eq!(
            live_page_name(untitled).as_deref(),
            Some("fallback.example")
        );
    }

    /// The echo says why a page did not open, never the causes under it.
    #[test]
    fn a_page_open_echo_says_why_without_its_diagnostics() {
        let display = anyhow::anyhow!("failed to bind /run/user/123/rho-chrome-1")
            .context(CannotDraw)
            .context("launch browser");
        assert_eq!(page_open_echo(&display), "this display cannot draw a page");
        let in_use = anyhow::Error::new(BrowserInUse).context("launch browser");
        assert_eq!(
            page_open_echo(&in_use),
            "page: the browser is in use by another rho-gui"
        );
        let other = anyhow::anyhow!("/tmp/rho/bridge.sock: connection refused")
            .context("browser extension request timed out: create");
        assert_eq!(
            page_open_echo(&other),
            "page did not open: browser extension request timed out: create"
        );
    }

    #[test]
    fn a_page_address_is_the_extensions_id_in_one_spelling() {
        let id = PageId(uuid::Uuid::parse_str("018fbe9a-4e55-7b7d-a57e-7f7f4f31d1cd").unwrap());
        let address = id.address();
        assert_eq!(address.key(), "page:018fbe9a-4e55-7b7d-a57e-7f7f4f31d1cd");
        assert_eq!(
            Address::parse(address.key())
                .as_ref()
                .and_then(PageId::from_address),
            Some(id)
        );
        // Other spellings of the same UUID would be other addresses of the
        // same page, so none of them reads.
        for other in [
            "web-018fbe9a-4e55-7b7d-a57e-7f7f4f31d1cd",
            "018FBE9A-4E55-7B7D-A57E-7F7F4F31D1CD",
            "018fbe9a4e557b7da57e7f7f4f31d1cd",
            "{018fbe9a-4e55-7b7d-a57e-7f7f4f31d1cd}",
        ] {
            assert_eq!(
                PageId::from_address(&Address::new("page", other)),
                None,
                "{other}"
            );
        }
        assert_eq!(
            PageId::from_address(&Address::new("thread", id.rest())),
            None
        );
    }

    #[test]
    fn a_typed_address_without_a_scheme_is_https_and_only_the_web_opens() {
        assert_eq!(
            typed_url("example.com/a?b=1").unwrap().as_str(),
            "https://example.com/a?b=1"
        );
        // A scheme the user named is kept, not upgraded.
        assert_eq!(
            typed_url("http://127.0.0.1:8765/").unwrap().as_str(),
            "http://127.0.0.1:8765/"
        );
        for other in [
            "ftp://example.com/",
            "file:///etc/passwd",
            "chrome://settings",
        ] {
            assert!(typed_url(other).is_none(), "{other}");
        }
        // No `://`, so it reads as a host with a port-like tail, which is
        // no web address rather than script.
        assert!(typed_url("javascript:alert(1)").is_none());
    }

    /// `open page` opens an address as one, and searches the web for any
    /// other words, a bare word too: only `localhost`, a host and port, a
    /// name with a top-level domain, an IP address or a scheme is an
    /// address.
    #[test]
    fn open_page_searches_the_web_for_words_that_are_no_address() {
        let opens = |typed: &str| match typed_page(typed, &[]) {
            Typed::Fresh(url) => url.to_string(),
            other => panic!("{typed}: {other:?}"),
        };
        for (typed, opened) in [
            ("localhost", "http://localhost/"),
            ("localhost:3000", "http://localhost:3000/"),
            ("intranet:8080/a", "http://intranet:8080/a"),
            ("example.com", "https://example.com/"),
            ("a.b/c", "https://a.b/c"),
            ("http://x", "http://x/"),
            ("192.168.1.4", "https://192.168.1.4/"),
            ("例子.中国", "https://xn--fsqu00a.xn--fiqs8s/"),
            ("foo", "https://www.google.com/search?q=foo"),
            ("two words", "https://www.google.com/search?q=two+words"),
            (
                "intranet/wiki",
                "https://www.google.com/search?q=intranet%2Fwiki",
            ),
            ("v1.2", "https://www.google.com/search?q=v1.2"),
            ("1234", "https://www.google.com/search?q=1234"),
            (
                "c++ & rust?",
                "https://www.google.com/search?q=c%2B%2B+%26+rust%3F",
            ),
            (
                "javascript:alert(1)",
                "https://www.google.com/search?q=javascript%3Aalert%281%29",
            ),
        ] {
            assert_eq!(opens(typed), opened, "{typed}");
        }
        // A scheme the web does not speak is no search.
        assert_eq!(typed_page("file:///etc/passwd", &[]), Typed::Nothing);
    }

    /// A link from a message reaches `open page <url>` whole: its path,
    /// query and fragment open as they were written.
    #[test]
    fn a_full_link_opens_as_written() {
        let link = "https://github.com/rho/rho/pull/12/files?diff=split&w=1#discussion_r9";
        assert_eq!(typed_url(link).unwrap().as_str(), link);
    }

    #[test]
    fn a_typed_local_server_is_plain_http() {
        for (typed, opened) in [
            (
                "127.0.0.1:18080/index.html",
                "http://127.0.0.1:18080/index.html",
            ),
            ("localhost:3000", "http://localhost:3000/"),
            ("[::1]:8080/a", "http://[::1]:8080/a"),
            // A dotted name or an address off this machine stays https.
            ("example.com:8443/x", "https://example.com:8443/x"),
            ("10.0.0.5:8080", "https://10.0.0.5:8080/"),
            ("127.example.com", "https://127.example.com/"),
            // A scheme the user named is kept either way.
            ("https://localhost:3000/", "https://localhost:3000/"),
        ] {
            assert_eq!(typed_url(typed).unwrap().as_str(), opened, "{typed}");
        }
    }

    #[test]
    fn recent_pages_put_the_one_last_visited_first() {
        let ids = [
            "00000000-0000-4000-8000-000000000201",
            "00000000-0000-4000-8000-000000000202",
            "00000000-0000-4000-8000-000000000203",
        ];
        // The page with the smallest id was visited longest ago, so an
        // order by id and an order by visit disagree.
        for (id, last_accessed_ms) in ids.iter().zip([100u64, 300, 200]) {
            crate::native_host::record_page_metadata(&serde_json::json!({
                "event": "page-metadata",
                "page_id": id,
                "title": id,
                "url": "https://example.com/",
                "last_accessed_ms": last_accessed_ms,
            }));
        }
        let ids: Vec<PageId> = ids.iter().map(|id| id.parse().unwrap()).collect();
        let order: Vec<PageId> = recent_pages()
            .into_iter()
            .map(|(page, _)| page)
            .filter(|page| ids.contains(page))
            .collect();
        assert_eq!(order, vec![ids[1], ids[2], ids[0]]);
    }
}

#[cfg(test)]
mod bookmark_tests {
    use super::*;

    fn tab(
        n: u128,
        url: &str,
        title: &str,
        bookmark: Option<BookmarkId>,
    ) -> (PageId, PageMetadata) {
        (
            PageId(uuid::Uuid::from_u128(n)),
            PageMetadata {
                title: title.to_owned(),
                url: url.to_owned(),
                opened_from: None,
                bookmark,
                last_accessed_ms: 0,
            },
        )
    }

    fn slack() -> (Url, BookmarkId) {
        let url = Url::parse("https://app.slack.com/client/T1").unwrap();
        let id = BookmarkId::of(&url);
        (url, id)
    }

    /// The reader went from the channel the bookmark opened to another:
    /// the bookmark still brings that tab back, not one at its address.
    #[test]
    fn a_bookmark_reuses_its_tab_after_the_reader_moved_on() {
        let (url, id) = slack();
        let pages = [
            // Another tab at the bookmark's very address, opened by hand,
            // and more recent: still not the bookmark's.
            tab(1, url.as_str(), "Slack | general", None),
            tab(
                2,
                "https://app.slack.com/client/T1/C9",
                "Slack | random",
                Some(id),
            ),
        ];
        assert_eq!(bookmark_page(&pages, id), Some(pages[1].0));
        // Another bookmark's tab is not this one's.
        let other = BookmarkId::of(&Url::parse("https://example.com/").unwrap());
        assert_eq!(bookmark_page(&pages, other), None);
    }

    /// The tab the bookmark opened closed: nothing is the bookmark's, so
    /// opening it makes a fresh tab, even with another at its address.
    #[test]
    fn a_bookmark_whose_tab_died_opens_a_fresh_one() {
        let (url, id) = slack();
        let pages = [tab(1, url.as_str(), "Slack | general", None)];
        assert_eq!(bookmark_page(&pages, id), None);
        assert_eq!(bookmark_page(&[], id), None);
    }

    /// `open page <url>` opens a second tab at an address a bookmark's tab
    /// already shows; only a page's name reaches an open page.
    #[test]
    fn open_page_at_an_address_always_opens_a_fresh_tab() {
        let (url, id) = slack();
        let pages = [tab(7, url.as_str(), "Slack | general", Some(id))];
        assert_eq!(typed_page(url.as_str(), &pages), Typed::Fresh(url.clone()));
        assert_eq!(
            typed_page("Slack | general", &pages),
            Typed::Page(pages[0].0)
        );
        // An untitled page is listed by its host, but its host typed is
        // an address, and opens fresh.
        let untitled = [tab(8, "https://docs.rs/tokio", "", None)];
        assert_eq!(
            typed_page("docs.rs", &untitled),
            Typed::Fresh(Url::parse("https://docs.rs/").unwrap())
        );
        assert_eq!(typed_page("file:///etc/passwd", &pages), Typed::Nothing);
    }

    /// A link is an address: it opens fresh even where a tab's title spells
    /// it, as a site with no title of its own may be titled by its URL.
    /// Words that are no address still reach a tab by its title.
    #[test]
    fn a_link_never_lands_on_a_tab_titled_by_its_url() {
        let link = "https://example.com/report";
        let pages = [
            tab(9, "https://example.com/report?old=1", link, None),
            tab(10, "https://ci.example.com/", "Nightly build", None),
        ];
        assert_eq!(
            typed_page(link, &pages),
            Typed::Fresh(Url::parse(link).unwrap())
        );
        assert_eq!(
            typed_page("example.com/report", &pages),
            Typed::Fresh(Url::parse(link).unwrap())
        );
        assert_eq!(typed_page("Nightly build", &pages), Typed::Page(pages[1].0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str, title: &str) -> PageMetadata {
        PageMetadata {
            title: title.to_owned(),
            url: url.to_owned(),
            opened_from: None,
            bookmark: None,
            last_accessed_ms: 0,
        }
    }

    /// The host the address is on leads, whatever title the site gives
    /// itself: a page titled as another site still shows where it is.
    #[test]
    fn a_page_is_headed_by_the_host_it_is_on_then_its_title() {
        assert_eq!(
            heading_of(Some(&tab(
                "https://login.evil.example/github.com/session",
                "Sign in to GitHub · GitHub"
            ))),
            "web › login.evil.example · Sign in to GitHub · GitHub"
        );
        assert_eq!(
            heading_of(Some(&tab("http://localhost:8080/x", ""))),
            "web › localhost:8080"
        );
        assert_eq!(
            heading_of(Some(&tab("about:blank", "New Tab"))),
            "web › New Tab"
        );
        assert_eq!(heading_of(None), "web › page");
    }
}

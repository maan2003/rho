//! Native web-page resources for rho.
//!
//! The bundled extension owns client-local page identity and persistence; this
//! crate owns browser runtime integration: the browser a window drives
//! ([`browser`]), the pages' bookmarks and the timers that close unshown
//! tabs, and, with the `ui` feature, gpui's page views and the system that
//! plugs them into the gpui frame ([`ui`]). The browser runs in the GUI
//! process; the agent host knows nothing of it.

#![cfg(target_os = "linux")]

pub mod bookmarks;
pub mod browser;
mod handoff;
pub mod native_host;
pub mod pages;
mod runtime;
mod store;
#[cfg(feature = "ui")]
mod view;

#[cfg(feature = "ui")]
pub mod ui;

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
pub use runtime::{CannotDraw, NoBrowser};
pub use store::{PageId, PageRecord};
use url::Url;
#[cfg(feature = "ui")]
pub use view::{BrowserModel as PageModel, BrowserView as PageView, PageMetadataChanged};

/// What a page is called while the browser has it open: its title, or the
/// host it is on.
pub fn live_page_name(id: PageId) -> Option<String> {
    let metadata = native_host::page_metadata(id)?;
    let title = metadata
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .take(80)
        .collect::<String>();
    if !title.is_empty() {
        return Some(title);
    }
    url::Url::parse(&metadata.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
}

/// Every tab the browser has open.
pub fn live_pages() -> Vec<(PageId, PageMetadata)> {
    native_host::page_metadata_entries()
}

pub fn page_open_echo(error: &anyhow::Error) -> &'static str {
    if error.is::<CannotDraw>() {
        "this display cannot draw a page"
    } else if error.is::<NoBrowser>() {
        "page: no browser found"
    } else {
        "page did not open"
    }
}

/// Where a page is, before its title: `web › …`.
pub const PLACE: &str = "web";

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

/// What the user typed at `page:` as a web address. With no scheme named,
/// `https://`, except for a host that is this machine or has no dot in its
/// name (`127.0.0.1:8080`, `localhost:3000`, `intranet/wiki`): those are
/// local servers, which rarely speak TLS, so `http://`. Only the web's own
/// schemes open.
pub fn typed_url(input: &str) -> Option<Url> {
    if input.contains("://") {
        let url = Url::parse(input).ok()?;
        return matches!(url.scheme(), "http" | "https").then_some(url);
    }
    let mut url = Url::parse(&format!("https://{input}")).ok()?;
    let local = match url.host() {
        Some(url::Host::Domain(name)) => !name.contains('.'),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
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

    #[test]
    fn a_page_open_echo_does_not_include_diagnostics() {
        let display = anyhow::anyhow!("failed to bind /run/user/123/rho-chrome-1")
            .context(CannotDraw)
            .context("launch browser");
        assert_eq!(page_open_echo(&display), "this display cannot draw a page");
        let other = anyhow::anyhow!("extension replied with internal error");
        assert_eq!(page_open_echo(&other), "page did not open");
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
            ("intranet/wiki", "http://intranet/wiki"),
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

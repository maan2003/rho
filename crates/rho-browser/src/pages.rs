//! Which pages are on their way out.
//!
//! A page is not the GUI's to keep. The browser owns it. A page the user
//! closes closes its tab at once, as closing any screen ends it: no back or
//! forward reaches it again, so a tab kept for one would be a tab nothing
//! can show. A page that is one of the user's places keeps its tab, shown
//! or not, as a page the window restores at start is. A tab that is
//! neither shown nor a place, one the browser restored from its last
//! session on its own or one a page opened by itself, is closed after
//! [`GRACE`], long enough to be found in `open page…`, short enough that a
//! day's browsing does not accumulate. Showing such a page takes its
//! timer back.
//!
//! The timers are the system's, the one thing that outlives every surface;
//! this is the bookkeeping that says when one starts and stops, kept
//! apart from any UI so it can be read and tested on its own. A timer is
//! held as `T`: dropping it is what cancels it.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::PageId;

/// How long a tab no screen shows is kept before it is closed.
pub const GRACE: Duration = Duration::from_secs(10 * 60);

pub struct Pages<T> {
    /// The tabs the browser said it has open, each by what it was called
    /// then: once a tab is gone the browser no longer says.
    live: HashMap<PageId, String>,
    /// The pages a surface shows.
    shown: HashSet<PageId>,
    /// Live pages no surface shows, each with the timer that closes it.
    closing: HashMap<PageId, T>,
}

/// What a change in the browser's tabs asks of the system.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Moved {
    /// Live pages nothing shows that have no timer yet.
    pub start: Vec<PageId>,
    /// Every page the browser no longer has, by what it was last called:
    /// the tab closed itself, was closed in the browser, or was closed
    /// for the window. Whatever place still holds one goes with it.
    pub gone: Vec<(PageId, String)>,
}

impl<T> Default for Pages<T> {
    fn default() -> Self {
        Self {
            live: HashMap::new(),
            shown: HashSet::new(),
            closing: HashMap::new(),
        }
    }
}

impl<T> Pages<T> {
    /// A surface shows `page`: whatever timer it had is dropped.
    pub fn show(&mut self, page: PageId) {
        self.shown.insert(page);
        self.closing.remove(&page);
    }

    /// The surface showing `page` went. Answers whether the browser still
    /// has its tab, for the caller to close.
    pub fn hide(&mut self, page: PageId) -> bool {
        self.shown.remove(&page);
        self.closing.remove(&page);
        self.live.contains_key(&page)
    }

    /// The browser's tabs are now `live`, each by its name, and `placed`
    /// are the pages among the user's places. A page that is gone takes
    /// its timer and its surface with it.
    pub fn live(&mut self, live: HashMap<PageId, String>, placed: &HashSet<PageId>) -> Moved {
        let mut gone: Vec<(PageId, String)> = std::mem::take(&mut self.live)
            .into_iter()
            .filter(|(page, _)| !live.contains_key(page))
            .collect();
        for (page, _) in &gone {
            self.shown.remove(page);
        }
        self.closing.retain(|page, _| live.contains_key(page));
        let mut start: Vec<PageId> = live
            .keys()
            .filter(|page| {
                !self.shown.contains(page)
                    && !placed.contains(page)
                    && !self.closing.contains_key(page)
            })
            .copied()
            .collect();
        self.live = live;
        start.sort();
        gone.sort();
        Moved { start, gone }
    }

    /// Holds the timer that will close `page`.
    pub fn closing(&mut self, page: PageId, timer: T) {
        self.closing.insert(page, timer);
    }

    /// `page`'s timer fired. Answers whether it still held the page: one
    /// taken back since is not to close anything.
    pub fn fired(&mut self, page: PageId) -> bool {
        self.closing.remove(&page).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(n: u128) -> PageId {
        PageId(uuid::Uuid::from_u128(n))
    }

    /// The browser's word: each page called by its number.
    fn live(pages: &[PageId]) -> HashMap<PageId, String> {
        pages.iter().map(|page| (*page, name(*page))).collect()
    }

    fn name(page: PageId) -> String {
        format!("tab {}", page.0.as_u128())
    }

    /// The timers held, by the page they close.
    fn timers(pages: &Pages<u32>) -> Vec<PageId> {
        let mut held: Vec<PageId> = pages.closing.keys().copied().collect();
        held.sort();
        held
    }

    #[test]
    fn a_shown_page_never_waits_and_the_rest_wait_once() {
        let (shown, restored) = (page(1), page(2));
        let mut pages = Pages::<u32>::default();
        pages.show(shown);
        let moved = pages.live(live(&[shown, restored]), &HashSet::new());
        assert_eq!(moved.start, vec![restored]);
        assert!(moved.gone.is_empty());
        pages.closing(restored, 1);
        // A second word from the browser starts nothing twice.
        assert_eq!(
            pages.live(live(&[shown, restored]), &HashSet::new()),
            Moved::default()
        );
        assert_eq!(timers(&pages), vec![restored]);
    }

    /// A page among the places keeps its tab though no screen shows it,
    /// as after a restart the window mounts none but the one in view; a
    /// tab no place holds waits.
    #[test]
    fn a_page_among_the_places_never_waits() {
        let (placed, stray) = (page(1), page(2));
        let mut pages = Pages::<u32>::default();
        let moved = pages.live(live(&[placed, stray]), &HashSet::from([placed]));
        assert_eq!(moved.start, vec![stray]);
    }

    #[test]
    fn showing_a_page_again_takes_its_timer_back() {
        let tab = page(1);
        let mut pages = Pages::<u32>::default();
        pages.live(live(&[tab]), &HashSet::new());
        pages.closing(tab, 1);
        pages.show(tab);
        assert!(timers(&pages).is_empty());
        // A timer taken back closes nothing if it fires anyway.
        assert!(!pages.fired(tab));
    }

    #[test]
    fn a_closed_page_closes_its_tab_and_keeps_no_timer() {
        let (closed, gone) = (page(1), page(2));
        let mut pages = Pages::<u32>::default();
        pages.show(closed);
        pages.show(gone);
        pages.live(live(&[closed, gone]), &HashSet::new());
        assert!(pages.hide(closed), "the tab is still open, so it closes");
        assert!(timers(&pages).is_empty());
        // The browser said the tab went first: there is nothing to close.
        pages.live(live(&[]), &HashSet::new());
        assert!(!pages.hide(gone));
    }

    #[test]
    fn a_page_the_browser_never_had_starts_no_timer() {
        // A surface over a page id the browser does not know (a stale
        // card) closes without leaving a timer for nothing.
        let stale = page(9);
        let mut pages = Pages::<u32>::default();
        pages.show(stale);
        assert!(!pages.hide(stale));
    }

    /// Every tab that went is gone, shown or not, so a place that holds
    /// it can go too; each by the name it had, which the browser no
    /// longer says once the tab is gone.
    #[test]
    fn a_page_the_browser_closed_takes_its_timer_and_its_surface() {
        let (shown, waiting, kept) = (page(1), page(2), page(3));
        let mut pages = Pages::<u32>::default();
        pages.show(shown);
        pages.live(live(&[shown, waiting, kept]), &HashSet::new());
        pages.closing(waiting, 1);
        pages.closing(kept, 2);
        let mut renamed = live(&[shown, waiting, kept]);
        renamed.insert(shown, "Slack | general".to_owned());
        pages.live(renamed, &HashSet::new());
        let moved = pages.live(live(&[kept]), &HashSet::new());
        assert_eq!(
            moved.gone,
            vec![
                (shown, "Slack | general".to_owned()),
                (waiting, name(waiting))
            ]
        );
        assert!(moved.start.is_empty());
        assert_eq!(timers(&pages), vec![kept]);
        // Its surface going later closes no tab: there is none.
        assert!(!pages.hide(shown));
        // Gone once is not gone again, and a page that was never live is
        // not gone when it is still missing.
        let fresh = page(4);
        pages.show(fresh);
        assert!(pages.live(live(&[kept]), &HashSet::new()).gone.is_empty());
    }

    /// A shown page whose tab went is no longer shown: if the browser
    /// ever lists it again, nothing shows it, so it waits like any other.
    #[test]
    fn a_gone_page_is_shown_no_more() {
        let tab = page(1);
        let mut pages = Pages::<u32>::default();
        pages.show(tab);
        pages.live(live(&[tab]), &HashSet::new());
        assert_eq!(
            pages.live(live(&[]), &HashSet::new()).gone,
            vec![(tab, name(tab))]
        );
        assert_eq!(pages.live(live(&[tab]), &HashSet::new()).start, vec![tab]);
    }
}

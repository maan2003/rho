//! A long list with only the items near the view in the page, as a
//! transcript of thousands of steps or a thread of thousands of messages.
//!
//! The screen keeps its scrolling element and tells the window where it
//! is scrolled ([`ListWindow::scrolled`]) and how tall it is
//! ([`ListWindow::viewed`]). [`Windowed`] draws the items within
//! [`MARGIN`] views of it, with a spacer above and below that holds the
//! height of the rest, so the scroll bar and the scroll stay as if every
//! item were in the page.
//!
//! An item's height is measured once it is drawn and kept by its key; one
//! never drawn has the screen's estimate. An item measured taller or
//! shorter than its estimate moves what is below it: a screen whose
//! reader holds the window ([`Windowed::resized`]) keeps the view on what
//! it showed.
//!
//! The window moves only where the view is. A key that reaches far, such
//! as a search, asks for the window there first ([`ListWindow::around`])
//! and scrolls there, then moves the point.
//!
//! The scroll is taken as the list's own: something above the list in
//! the same scroller, such as a brief, moves the window by its height,
//! which the margin covers.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use dioxus_native::prelude::*;

/// How far beyond the view, in views, items are drawn: far enough that
/// `j`, `k` and a wheel mount the next ones before they come into view.
pub const MARGIN: f64 = 1.5;

/// The view's height until the scroller says it: about a window's.
const VIEW: f64 = 1200.0;

/// Where the list is scrolled to and how tall its view is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    top: f64,
    height: Option<f64>,
}

/// One list's window: which of its items are drawn. Cheap to copy.
#[derive(Clone, Copy, PartialEq)]
pub struct ListWindow {
    keys: Memo<Rc<[String]>>,
    /// Each item's top, and the list's height last: measured heights
    /// where they are known, estimates elsewhere.
    tops: Memo<Rc<[f64]>>,
    measured: Signal<HashMap<String, f64>>,
    view: Signal<View>,
    mounted: Memo<Range<usize>>,
}

/// The window of a list whose items are `keys`, in order. `estimate`
/// says how tall the item at an index is before it is drawn.
pub fn use_list_window(
    keys: Memo<Rc<[String]>>,
    estimate: impl Fn(usize) -> f64 + 'static,
) -> ListWindow {
    let measured = use_signal(HashMap::<String, f64>::new);
    let view = use_signal(|| View {
        top: 0.0,
        height: None,
    });
    let tops = use_memo(move || {
        let keys = keys.read();
        let measured = measured.read();
        tops(&keys, |at| {
            measured
                .get(&keys[at])
                .copied()
                .unwrap_or_else(|| estimate(at))
        })
    });
    let mounted = use_memo(move || {
        let view = view();
        within(&tops.read(), view.top, view.height.unwrap_or(VIEW))
    });
    ListWindow {
        keys,
        tops,
        measured,
        view,
        mounted,
    }
}

impl ListWindow {
    /// The items drawn, as indices into the keys. Reading it subscribes
    /// to its changes.
    pub fn mounted(&self) -> Range<usize> {
        (self.mounted)()
    }

    /// Where the list is scrolled to, from the scroller's `onscroll`.
    pub fn scrolled(&self, top: f64) {
        let mut view = self.view;
        if view.peek().top != top {
            view.write().top = top;
        }
    }

    /// How tall the view is, from the scroller's `onresize`.
    pub fn viewed(&self, height: f64) {
        let mut view = self.view;
        if view.peek().height != Some(height) {
            view.write().height = Some(height);
        }
    }

    /// Draws the items around the one at `index`, for a key that reaches
    /// it from far away. Answers where the item is thought to start, to
    /// scroll there: the window is drawn as if scrolled there already, and
    /// the scroll that follows keeps it there.
    pub fn around(&self, index: usize) -> Option<f64> {
        let top = *self.tops.peek().get(index)?;
        self.scrolled(top);
        Some(top)
    }

    /// The index of the item `key`.
    pub fn index(&self, key: &str) -> Option<usize> {
        self.keys.peek().iter().position(|kept| kept == key)
    }

    fn measure(&self, key: &str, height: f64) {
        let mut measured = self.measured;
        if measured.peek().get(key) != Some(&height) {
            measured.write().insert(key.to_owned(), height);
        }
    }
}

/// The top of each item, and the list's height after them.
fn tops(keys: &[String], height: impl Fn(usize) -> f64) -> Rc<[f64]> {
    let mut top = 0.0;
    let mut tops = Vec::with_capacity(keys.len() + 1);
    for at in 0..keys.len() {
        tops.push(top);
        top += height(at);
    }
    tops.push(top);
    tops.into()
}

/// The items that reach within [`MARGIN`] views of a view `height` tall
/// scrolled to `top`.
fn within(tops: &[f64], top: f64, height: f64) -> Range<usize> {
    let items = tops.len() - 1;
    let from = top - MARGIN * height;
    let to = top + (1.0 + MARGIN) * height;
    // The first item that ends below `from`, up to the first that starts
    // at or below `to`.
    let first = tops[1..].partition_point(|end| *end <= from);
    let last = tops[..items].partition_point(|start| *start < to);
    first..last.max(first)
}

/// A list's items as its window draws them: `item` draws the one at an
/// index. `resized` is told when a drawn item changes height, so a reader
/// can hold the view on what it showed.
#[component]
pub fn Windowed(
    window: ListWindow,
    item: Callback<usize, Element>,
    resized: Option<Callback<()>>,
) -> Element {
    let mounted = window.mounted();
    let keys = window.keys.read();
    let tops = window.tops.read();
    let above = tops[mounted.start];
    let below = tops[tops.len() - 1] - tops[mounted.end];
    rsx! {
        div { style: "height: {above}px" }
        for at in mounted {
            div {
                key: "{keys[at]}",
                onresize: {
                    let key = keys[at].clone();
                    move |event: Event<ResizeData>| {
                        if let Ok(size) = event.get_border_box_size() {
                            window.measure(&key, size.height);
                            if let Some(resized) = resized {
                                resized(());
                            }
                        }
                    }
                },
                {item(at)}
            }
        }
        div { style: "height: {below}px" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: usize) -> Vec<String> {
        (0..n).map(|at| at.to_string()).collect()
    }

    /// Items 100 tall, a view 300 tall: the window reaches a view and a
    /// half above and below it, and an item half in the margin is in.
    #[test]
    fn the_window_holds_the_view_and_its_margins() {
        let tops = tops(&keys(100), |_| 100.0);
        // Scrolled to 1000: from 550 to 1750, items 5 to 17.
        assert_eq!(within(&tops, 1000.0, 300.0), 5..18);
        // From 700 to 1900 exactly: the item ending at 700 and the one
        // starting at 1900 are out.
        assert_eq!(within(&tops, 1150.0, 300.0), 7..19);
        // At the top, nothing above.
        assert_eq!(within(&tops, 0.0, 300.0), 0..8);
        // Past the end, the last few.
        assert_eq!(within(&tops, 9700.0, 300.0), 92..100);
    }

    /// A measured item moves the tops below it, not above.
    #[test]
    fn heights_differ_item_by_item() {
        let tops = tops(&keys(4), |at| if at == 1 { 250.0 } else { 10.0 });
        assert_eq!(&*tops, [0.0, 10.0, 260.0, 270.0, 280.0]);
        // One tall item filling the view is the window, with its margins.
        assert_eq!(within(&tops, 100.0, 10.0), 1..2);
    }

    #[test]
    fn an_empty_list_draws_nothing() {
        let tops = tops(&[], |_| 10.0);
        assert_eq!(within(&tops, 0.0, 300.0), 0..0);
    }
}

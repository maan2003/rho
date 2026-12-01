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
//! Items are numbered from the oldest, and a list says which end its
//! newest is drawn at ([`Newest`]): a thread draws its newest message at
//! the top, a transcript its newest step at the bottom. A new item then
//! extends the list without moving the numbers of those before it, and
//! the window sums the heights again only from the first item that
//! changed, so a list of thousands that grows by one costs one.
//!
//! A list hands its items in runs ([`Items`]): a run that is the same as
//! last time is passed over whole, so a list whose newest run changes
//! costs that run, not every item before it.
//!
//! An item's height is measured once it is drawn and kept by its key; one
//! never drawn has the list's estimate ([`Item::estimate`]). An item
//! measured taller or shorter than its estimate moves what is past it: a
//! screen whose reader holds the window ([`Windowed::resized`]) keeps the
//! view on what it showed.
//!
//! The items in view are drawn at once, and the margin a frame at a time:
//! each frame after one that laid items out draws one more, at the edge
//! that reaches less far past the view, until the margin is full. A
//! frame's work is then the items in view, or one item, not every item of
//! the margins, which a thread of long messages makes tens of
//! milliseconds. Items already drawn that are still within the margin
//! stay drawn as the view moves. Until the scroller says how tall the view
//! is, which it does as the first frame is laid out, none are drawn.
//!
//! The window moves only where the view is. A key that reaches far, such
//! as a search, asks for the window there first ([`ListWindow::around`])
//! and scrolls there, then moves the point.
//!
//! The scroll is taken as the list's own: something above the list in
//! the same scroller, such as a brief, moves the window by its height,
//! which the margin covers.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dioxus_native::prelude::*;

/// How far beyond the view, in views, items are drawn: far enough that
/// `j`, `k` and a wheel mount the next ones before they come into view.
pub const MARGIN: f64 = 1.5;

/// How far beyond the view, in views, items are drawn at once rather
/// than a frame at a time: what sits above the list in its scroller, such
/// as a thread's draft or a transcript's brief, moves the view off the
/// list's own scroll by its height, which this covers.
const NEAR: f64 = 0.25;

/// One item of a list, as the window lays it out before it is drawn.
#[derive(Clone, Debug)]
pub struct Item {
    /// Stable for as long as the item is the same one.
    pub key: Rc<str>,
    /// About how tall it is, until it is drawn and measured.
    pub estimate: f64,
    /// What it draws, as its list stamps it: a drawn item is drawn again
    /// when its stamp changes, or when what its drawing reads does. A list
    /// whose drawing reads all it draws stamps every item 0.
    pub stamp: u64,
}

impl Item {
    /// Whether `other` lays out as this one: the same item, as tall.
    fn lays_out_as(&self, other: &Self) -> bool {
        self.key == other.key && self.estimate.to_bits() == other.estimate.to_bits()
    }
}

/// Items are the same when they lay out the same and their stamps are:
/// so a run is its `Rc` and compares as one without looking at its items.
impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.lays_out_as(other) && self.stamp == other.stamp
    }
}

impl Eq for Item {}

/// A list's items, oldest first, in runs: a run the same `Rc` as before
/// is taken as the same items without looking at them.
pub type Items = Rc<[Rc<[Item]>]>;

/// Which end of a list its newest item is drawn at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Newest {
    Top,
    Bottom,
}

/// Where the list is scrolled to and how tall its view is: none until
/// the scroller says it, as the first frame is laid out, which then
/// draws again with what is near the view.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    top: f64,
    height: Option<f64>,
}

/// One list's window: which of its items are drawn. Cheap to copy.
#[derive(Clone, Copy, PartialEq)]
pub struct ListWindow {
    items: Memo<Items>,
    newest: Newest,
    sums: CopyValue<Rc<RefCell<Sums>>>,
    /// Moves each time [`Self::sums`] is summed again.
    summed: Memo<u64>,
    measured: Signal<HashMap<Rc<str>, f64>>,
    view: Signal<View>,
    /// The items drawn by the last step of the margin, which the window
    /// keeps where they are still within it.
    grown: Signal<Range<usize>>,
    mounted: Memo<Range<usize>>,
    growing: CopyValue<Growing>,
}

/// What steps the margin on, a frame at a time.
struct Growing {
    /// Where a step waits for the frame to be drawn: the window's thread
    /// has no reactor.
    runtime: tokio::runtime::Handle,
    /// A step waits.
    due: Cell<bool>,
    /// When a drawn item last said its size, or the view moved: the
    /// frame being laid out then.
    laid_out: Cell<Instant>,
}

/// How long a step waits after the last item laid out. A frame lays out
/// again within it while it settles, as a frame's items say their sizes
/// and are drawn anew, and then it is drawn: a step taken sooner would be
/// laid out in the same frame.
const QUIET: Duration = Duration::from_millis(1);

/// The window of a list whose items are `items`, oldest first, with its
/// newest drawn at the `newest` end; its margin waits for frames on
/// `runtime`.
pub fn use_list_window(
    items: Memo<Items>,
    newest: Newest,
    runtime: tokio::runtime::Handle,
) -> ListWindow {
    let measured = use_signal(HashMap::<Rc<str>, f64>::new);
    let view = use_signal(|| View {
        top: 0.0,
        height: None,
    });
    let sums = use_hook(|| CopyValue::new(Rc::new(RefCell::new(Sums::default()))));
    let summed = use_memo(move || {
        let items = items.read();
        let measured = measured.read();
        let sums = sums.peek().clone();
        let mut sums = sums.borrow_mut();
        sums.follow(&items, &measured);
        sums.summed
    });
    let grown = use_signal(|| 0..0);
    let mounted = use_memo(move || {
        summed.read();
        let view = view();
        let sums = sums.peek().clone();
        let sums = sums.borrow();
        drawn(&sums.starts, newest, view, &grown())
    });
    let growing = use_hook(|| {
        CopyValue::new(Growing {
            runtime,
            due: Cell::new(false),
            laid_out: Cell::new(Instant::now()),
        })
    });
    ListWindow {
        items,
        newest,
        sums,
        summed,
        measured,
        view,
        grown,
        mounted,
        growing,
    }
}

impl ListWindow {
    /// The items drawn, as indices into the items. Reading it subscribes
    /// to its changes.
    pub fn mounted(&self) -> Range<usize> {
        (self.mounted)()
    }

    /// Where the list is scrolled to, from the scroller's `onscroll`.
    pub fn scrolled(&self, top: f64) {
        let mut view = self.view;
        if view.peek().top != top {
            view.write().top = top;
            self.grow();
        }
    }

    /// How tall the view is, once [`Self::viewed`] said. Reading it
    /// subscribes to the view, its scrolling too.
    pub fn viewed_height(&self) -> Option<f64> {
        (self.view)().height
    }

    /// How tall the view is, from the scroller's `onresize`.
    pub fn viewed(&self, height: f64) {
        let mut view = self.view;
        if view.peek().height != Some(height) {
            view.write().height = Some(height);
            self.grow();
        }
    }

    /// Draws one more item of the margin once this frame is drawn, if the
    /// margin is not full: [`QUIET`] after the last item laid out. Told as
    /// a frame is laid out: when a drawn item says its size, or the view
    /// moved.
    fn grow(&self) {
        let growing = self.growing.peek();
        growing.laid_out.set(Instant::now());
        if growing.due.replace(true) {
            return;
        }
        let window = *self;
        spawn(async move {
            loop {
                let quiet = window.growing.peek().laid_out.get() + QUIET;
                if Instant::now() >= quiet {
                    break;
                }
                let runtime = window.growing.peek().runtime.clone();
                let _ = runtime
                    .spawn(async move { tokio::time::sleep_until(quiet.into()).await })
                    .await;
            }
            window.growing.peek().due.set(false);
            window.summed.peek();
            let view = *window.view.peek();
            let sums = window.sums.peek().clone();
            let starts = &sums.borrow().starts;
            let mounted = drawn(starts, window.newest, view, &window.grown.peek());
            let next = step(starts, window.newest, view, mounted.clone());
            if next != mounted {
                let mut grown = window.grown;
                grown.set(next);
            }
        });
    }

    /// Draws the items around the one at `index`, for a key that reaches
    /// it from far away. Answers where the item is thought to start, to
    /// scroll there: the window is drawn as if scrolled there already, and
    /// the scroll that follows keeps it there.
    pub fn around(&self, index: usize) -> Option<f64> {
        self.summed.peek();
        let sums = self.sums.peek().clone();
        let top = span(&sums.borrow().starts, self.newest, index)?.start;
        self.scrolled(top);
        Some(top)
    }

    /// Keeps the height the item `key`, drawn at `at`, measured.
    fn measure(&self, at: usize, key: &Rc<str>, height: f64) {
        let mut measured = self.measured;
        if measured.peek().get(key) == Some(&height) {
            return;
        }
        let sums = self.sums.peek().clone();
        let mut sums = sums.borrow_mut();
        // The item drawn may since have moved; then sum from the first.
        let at = match sums.item(at) {
            Some(item) if item.key == *key => at,
            _ => 0,
        };
        sums.moved = Some(sums.moved.map_or(at, |moved| moved.min(at)));
        drop(sums);
        measured.write().insert(key.clone(), height);
    }
}

/// Where each item starts, counted from the oldest end of the list, kept
/// as the items change.
#[derive(Default)]
struct Sums {
    /// The items summed, oldest first.
    items: Items,
    /// Where each run's first item is among all of them, and how many
    /// items there are after them.
    firsts: Vec<usize>,
    /// Where each item starts from the oldest end, and the list's height
    /// after them.
    starts: Vec<f64>,
    /// The first item measured anew since the items were summed.
    moved: Option<usize>,
    summed: u64,
}

impl Sums {
    /// Sums the heights of `items` again from the first that differs from
    /// those summed, or was measured anew: measured heights where they are
    /// known, estimates elsewhere.
    fn follow(&mut self, items: &Items, measured: &HashMap<Rc<str>, f64>) {
        if self.firsts.is_empty() {
            self.firsts.push(0);
        }
        // The runs the same `Rc` as before are passed over whole, the
        // others looked at item by item, up to the first item that changed.
        let (mut runs, mut same) = (0, 0);
        for (was, now) in self.items.iter().zip(items.iter()) {
            if !Rc::ptr_eq(was, now) {
                let equal = was
                    .iter()
                    .zip(now.iter())
                    .take_while(|(was, now)| was.lays_out_as(now))
                    .count();
                same += equal;
                if equal != was.len() || equal != now.len() {
                    break;
                }
            } else {
                same += now.len();
            }
            runs += 1;
        }
        let from = self.moved.take().map_or(same, |moved| moved.min(same));
        self.firsts.truncate(runs + 1);
        for run in &items[runs..] {
            self.firsts
                .push(self.firsts[self.firsts.len() - 1] + run.len());
        }
        self.starts.truncate(from + 1);
        if self.starts.is_empty() {
            self.starts.push(0.0);
        }
        let mut end = self.starts[from];
        let run = self.run_of(from);
        let unsummed = items[run.min(items.len())..]
            .iter()
            .flat_map(|run| run.iter())
            .skip(from - self.firsts[run]);
        for item in unsummed {
            end += measured.get(&item.key).copied().unwrap_or(item.estimate);
            self.starts.push(end);
        }
        self.items = items.clone();
        self.summed += 1;
    }

    /// The run the item at `at` is in; past the last item, the number of
    /// runs.
    fn run_of(&self, at: usize) -> usize {
        self.firsts
            .partition_point(|first| *first <= at)
            .saturating_sub(1)
    }

    /// The item at `at` among all of them.
    fn item(&self, at: usize) -> Option<&Item> {
        let run = self.run_of(at);
        self.items.get(run)?.get(at - self.firsts.get(run)?)
    }
}

/// Where the item at `at` is drawn from the top of the list, top to
/// bottom.
fn span(starts: &[f64], newest: Newest, at: usize) -> Option<Range<f64>> {
    let (start, end) = (*starts.get(at)?, *starts.get(at + 1)?);
    let height = starts[starts.len() - 1];
    Some(match newest {
        Newest::Bottom => start..end,
        Newest::Top => height - end..height - start,
    })
}

/// The items drawn: those [`NEAR`] `view` and those of `grown` still
/// within its margin, when they join up with them; otherwise those near
/// the view. Past the list's end, its margin. None while the view's
/// height is not known.
fn drawn(starts: &[f64], newest: Newest, view: View, grown: &Range<usize>) -> Range<usize> {
    let Some(height) = view.height else {
        return 0..0;
    };
    let seen = within(starts, newest, view.top, height, NEAR);
    let reach = within(starts, newest, view.top, height, MARGIN);
    if seen.is_empty() {
        return reach;
    }
    let kept = grown.start.max(reach.start)..grown.end.min(reach.end);
    if kept.is_empty() || kept.end < seen.start || seen.end < kept.start {
        return seen;
    }
    seen.start.min(kept.start)..seen.end.max(kept.end)
}

/// `mounted` with one more item of the margin of `view`: at the edge that
/// reaches less far past the view, the end nearer the newest when both
/// reach as far; as it is when the margin is full.
fn step(starts: &[f64], newest: Newest, view: View, mounted: Range<usize>) -> Range<usize> {
    let Some(height) = view.height else {
        return mounted;
    };
    let reach = within(starts, newest, view.top, height, MARGIN);
    let seen = within(starts, newest, view.top, height, NEAR);
    if mounted.is_empty() || seen.is_empty() {
        return mounted;
    }
    // How far past the view the drawn items go at each end, counted from
    // the oldest end.
    let before = starts[seen.start] - starts[mounted.start];
    let after = starts[mounted.end] - starts[seen.end];
    let (older, newer) = (mounted.start > reach.start, mounted.end < reach.end);
    match (older, newer) {
        (true, true) if before < after => mounted.start - 1..mounted.end,
        (_, true) => mounted.start..mounted.end + 1,
        (true, false) => mounted.start - 1..mounted.end,
        (false, false) => mounted,
    }
}

/// The items that reach within `margin` views of a view `height` tall
/// scrolled to `top`.
fn within(starts: &[f64], newest: Newest, top: f64, height: f64, margin: f64) -> Range<usize> {
    let items = starts.len() - 1;
    let (from, to) = (top - margin * height, top + (1.0 + margin) * height);
    // The same reach, counted from the oldest end.
    let (from, to) = match newest {
        Newest::Bottom => (from, to),
        Newest::Top => (starts[items] - to, starts[items] - from),
    };
    // The first item that ends past `from`, up to the first that starts
    // at or past `to`.
    let first = starts[1..].partition_point(|end| *end <= from);
    let last = starts[..items].partition_point(|start| *start < to);
    first..last.max(first)
}

/// A list's items as its window draws them, with the newest at its end:
/// `item` draws the one at an index. `resized` is told when a drawn item
/// changes height, so a reader can hold the view on what it showed.
#[component]
pub fn Windowed(
    window: ListWindow,
    item: Callback<usize, Element>,
    resized: Option<Callback<()>>,
) -> Element {
    let mounted = window.mounted();
    window.summed.read();
    let sums = window.sums.peek().clone();
    let sums = sums.borrow();
    let starts = &sums.starts;
    let height = starts[starts.len() - 1];
    let (before, after) = (starts[mounted.start], height - starts[mounted.end]);
    let drawn = |at: usize| {
        let item = sums.item(at).expect("a mounted item is among the items");
        (at, item.key.clone(), item.stamp)
    };
    let (above, below, drawn): (f64, f64, Vec<(usize, Rc<str>, u64)>) = match window.newest {
        Newest::Bottom => (before, after, mounted.map(drawn).collect()),
        Newest::Top => (after, before, mounted.rev().map(drawn).collect()),
    };
    rsx! {
        div { style: "height: {above}px" }
        for (at, id, stamp) in drawn {
            Row {
                key: "{id}",
                window,
                at,
                id,
                stamp,
                item,
                resized,
            }
        }
        div { style: "height: {below}px" }
    }
}

/// The item `id`, at `at`, as `item` draws it: its own component, so a
/// list that changes draws again only the items that moved or whose
/// stamps or reads changed, not every one in the window.
#[component]
fn Row(
    window: ListWindow,
    at: usize,
    id: Rc<str>,
    /// Drawn again when it changes ([`Item::stamp`]).
    stamp: u64,
    item: Callback<usize, Element>,
    resized: Option<Callback<()>>,
) -> Element {
    let _ = stamp;
    let key = id;
    rsx! {
        div {
            onresize: move |event: Event<ResizeData>| {
                if let Ok(size) = event.get_border_box_size() {
                    window.measure(at, &key, size.height);
                    if let Some(resized) = resized {
                        resized(());
                    }
                }
                window.grow();
            },
            {item(at)}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(heights: &[f64]) -> Items {
        runs(&[heights])
    }

    /// Runs of items as tall as `heights`, each keyed by where it is among
    /// all of them.
    fn runs(heights: &[&[f64]]) -> Items {
        let mut at = 0;
        heights
            .iter()
            .map(|run| {
                run.iter()
                    .map(|estimate| {
                        at += 1;
                        Item {
                            key: (at - 1).to_string().into(),
                            estimate: *estimate,
                            stamp: 0,
                        }
                    })
                    .collect()
            })
            .collect()
    }

    /// What the listed items say and their stamps, and how often each was
    /// drawn.
    #[derive(Clone)]
    struct Listed {
        said: Signal<Vec<(String, f64, u64)>>,
        drawn: Rc<RefCell<Vec<usize>>>,
    }

    #[allow(non_snake_case)]
    fn List() -> Element {
        let listed = use_context_provider(|| Listed {
            said: Signal::new(Vec::new()),
            drawn: Rc::default(),
        });
        let said = listed.said;
        let items = use_memo(move || -> Items {
            let said = said.read();
            Rc::from([said
                .iter()
                .enumerate()
                .map(|(at, (_, estimate, stamp))| Item {
                    key: at.to_string().into(),
                    estimate: *estimate,
                    stamp: *stamp,
                })
                .collect::<Rc<[Item]>>()])
        });
        let window = use_list_window(items, Newest::Bottom, tokio::runtime::Handle::current());
        // As the scroller would say once laid out.
        use_hook(|| window.viewed(1200.0));
        rsx! {
            Windowed {
                window,
                // Peeked, as a list that stamps its items draws.
                item: move |at: usize| {
                    let mut drawn = listed.drawn.borrow_mut();
                    let len = drawn.len().max(at + 1);
                    drawn.resize(len, 0);
                    drawn[at] += 1;
                    let words = said.peek()[at].0.clone();
                    rsx! { "{words}" }
                },
            }
        }
    }

    /// A list that changes draws again only the items whose stamps
    /// changed, and the ones that came; one only taller is laid out
    /// again, not drawn.
    #[test]
    fn a_window_draws_again_only_the_items_whose_stamps_changed() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let _entered = runtime.enter();
        let mut dom = VirtualDom::new(List);
        dom.rebuild_in_place();
        let listed: Listed = dom.in_scope(ScopeId::APP, consume_context);
        let mut said = listed.said;
        let mut settle = |dom: &mut VirtualDom, change: &dyn Fn(&mut Vec<(String, f64, u64)>)| {
            dom.in_runtime(|| change(&mut said.write()));
            dom.render_immediate_to_vec();
            listed.drawn.borrow().clone()
        };
        let words = |words: &str, stamp| (words.to_owned(), 20.0, stamp);
        let drawn = settle(&mut dom, &|said| {
            *said = vec![words("one", 1), words("two", 2), words("three", 3)];
        });
        assert_eq!(drawn, [1, 1, 1]);
        let drawn = settle(&mut dom, &|said| said[1] = words("two, edited", 4));
        assert_eq!(drawn, [1, 2, 1], "the one whose stamp changed");
        let drawn = settle(&mut dom, &|said| said.push(words("four", 5)));
        assert_eq!(drawn, [1, 2, 1, 1], "the one that came");
        let drawn = settle(&mut dom, &|said| said[0].1 = 40.0);
        assert_eq!(drawn, [1, 2, 1, 1], "a taller one is not drawn again");
    }

    fn summed(heights: &[f64]) -> Vec<f64> {
        let mut sums = Sums::default();
        sums.follow(&items(heights), &HashMap::new());
        sums.starts
    }

    /// Items 100 tall, a view 300 tall: the window reaches a view and a
    /// half above and below it, and an item half in the margin is in.
    #[test]
    fn the_window_holds_the_view_and_its_margins() {
        let starts = summed(&[100.0; 100]);
        let within = |top| within(&starts, Newest::Bottom, top, 300.0, MARGIN);
        // Scrolled to 1000: from 550 to 1750, items 5 to 17.
        assert_eq!(within(1000.0), 5..18);
        // From 700 to 1900 exactly: the item ending at 700 and the one
        // starting at 1900 are out.
        assert_eq!(within(1150.0), 7..19);
        // At the top, nothing above.
        assert_eq!(within(0.0), 0..8);
        // Past the end, the last few.
        assert_eq!(within(9700.0), 92..100);
    }

    /// With the newest at the top, the top of the list is its last item,
    /// and the reach counts from there.
    #[test]
    fn a_list_newest_on_top_draws_from_its_last_item() {
        // Item 0, the oldest, is 250 tall and at the bottom.
        let starts = summed(&[250.0, 10.0, 10.0, 10.0]);
        assert_eq!(span(&starts, Newest::Top, 3), Some(0.0..10.0));
        assert_eq!(span(&starts, Newest::Top, 0), Some(30.0..280.0));
        assert_eq!(span(&starts, Newest::Bottom, 0), Some(0.0..250.0));
        // A view 10 tall at the top reaches 25 below it: the three short
        // items, not the tall one, which starts at 30.
        assert_eq!(within(&starts, Newest::Top, 0.0, 10.0, MARGIN), 1..4);
        // Scrolled to 100, from 85 to 125: only the tall one.
        assert_eq!(within(&starts, Newest::Top, 100.0, 10.0, MARGIN), 0..1);
        let starts = summed(&[100.0; 100]);
        // Scrolled to 1000 of 10000 from the top is 8250 to 9450 from
        // the oldest end: items 82 to 94.
        assert_eq!(within(&starts, Newest::Top, 1000.0, 300.0, MARGIN), 82..95);
    }

    /// A measured item moves the starts past it, not before.
    #[test]
    fn heights_differ_item_by_item() {
        let starts = summed(&[10.0, 250.0, 10.0, 10.0]);
        assert_eq!(starts, [0.0, 10.0, 260.0, 270.0, 280.0]);
        // One tall item filling the view is the window, with its margins.
        assert_eq!(within(&starts, Newest::Bottom, 100.0, 10.0, MARGIN), 1..2);
    }

    /// The items are summed again from the first that changed or was
    /// measured anew, and the sums are those of the whole list summed
    /// afresh.
    #[test]
    fn sums_follow_the_items_from_the_first_that_changed() {
        let mut sums = Sums::default();
        let mut measured = HashMap::new();
        sums.follow(&items(&[10.0, 20.0, 30.0]), &measured);
        // One more: those before it are as they were.
        let grown = items(&[10.0, 20.0, 30.0, 40.0]);
        sums.follow(&grown, &measured);
        assert_eq!(sums.starts, [0.0, 10.0, 30.0, 60.0, 100.0]);
        // The second is drawn 5 tall: from it on, the sums move.
        measured.insert(grown[0][1].key.clone(), 5.0);
        sums.moved = Some(1);
        sums.follow(&grown, &measured);
        assert_eq!(sums.starts, [0.0, 10.0, 15.0, 45.0, 85.0]);
        // A height that moved before the first change, untold, is not
        // summed again: the sums go only from what changed.
        measured.insert(grown[0][0].key.clone(), 1.0);
        let edited = items(&[10.0, 20.0, 30.0, 4.0]);
        sums.follow(&edited, &measured);
        assert_eq!(sums.starts, [0.0, 10.0, 15.0, 45.0, 49.0]);
        // The list renumbered from its start: summed whole.
        sums.follow(&items(&[7.0]), &measured);
        assert_eq!(sums.starts, [0.0, 1.0]);
    }

    /// In runs, a run the same `Rc` is passed over, one made again with
    /// the same items is looked at item by item, and the sums go from the
    /// first item that changed, in whichever run it is.
    #[test]
    fn sums_follow_runs_from_the_first_item_that_changed() {
        let mut sums = Sums::default();
        let mut measured = HashMap::new();
        let first = runs(&[&[10.0, 20.0], &[], &[30.0, 40.0], &[50.0]]);
        sums.follow(&first, &measured);
        assert_eq!(sums.starts, [0.0, 10.0, 30.0, 60.0, 100.0, 150.0]);
        assert_eq!(sums.item(2).map(|item| &*item.key), Some("2"));
        assert_eq!(sums.item(4).map(|item| &*item.key), Some("4"));
        assert_eq!(sums.item(5), None);
        // Heights that moved untold show which items are summed again.
        for key in ["0", "2", "3", "4"] {
            measured.insert(Rc::from(key), 1.0);
        }
        // The first run kept, the third made again with its first item the
        // same and its second changed: from that second item on.
        let again = runs(&[&[10.0, 20.0], &[], &[30.0, 45.0], &[50.0]]);
        let again: Items = [
            first[0].clone(),
            again[1].clone(),
            again[2].clone(),
            first[3].clone(),
        ]
        .into();
        sums.follow(&again, &measured);
        assert_eq!(sums.starts, [0.0, 10.0, 30.0, 60.0, 61.0, 62.0]);
        // A run made again the same, before a run that grew: from the
        // grown run's new item.
        let same: Items = runs(&[&[10.0, 20.0], &[], &[30.0, 45.0], &[50.0, 60.0]]);
        let same: Items = [
            again[0].clone(),
            again[1].clone(),
            same[2].clone(),
            same[3].clone(),
        ]
        .into();
        sums.follow(&same, &measured);
        assert_eq!(sums.starts, [0.0, 10.0, 30.0, 60.0, 61.0, 62.0, 122.0]);
        assert_eq!(sums.item(5).map(|item| &*item.key), Some("5"));
        // One run fewer at the end: the starts end with it.
        sums.follow(&same[..3].into(), &measured);
        assert_eq!(sums.starts, [0.0, 10.0, 30.0, 60.0, 61.0]);
        assert_eq!(sums.item(4), None);
    }

    fn view(top: f64, height: f64) -> View {
        View {
            top,
            height: Some(height),
        }
    }

    /// The steps of the margin from the items first drawn, each drawn as
    /// the window would draw it, until a step adds nothing.
    fn steps(starts: &[f64], newest: Newest, view: View) -> Vec<Range<usize>> {
        let mut mounted = drawn(starts, newest, view, &(0..0));
        let mut steps = vec![mounted.clone()];
        loop {
            let next = step(starts, newest, view, mounted.clone());
            if next == mounted {
                return steps;
            }
            mounted = drawn(starts, newest, view, &next);
            assert_eq!(mounted, next, "a step is drawn as it is");
            steps.push(mounted.clone());
        }
    }

    /// Items 100 tall, a view 300 tall at 1000: the items within a quarter
    /// view of it, 925 to 1375, are drawn at once; then one more a frame,
    /// at the edge reaching less far past the view, until the margin, 550
    /// to 1750, is full.
    #[test]
    fn the_view_is_drawn_at_once_and_its_margin_an_item_a_frame() {
        let starts = summed(&[100.0; 100]);
        let steps = steps(&starts, Newest::Bottom, view(1000.0, 300.0));
        assert_eq!(
            steps,
            [
                9..14,
                9..15,
                8..15,
                8..16,
                7..16,
                7..17,
                6..17,
                6..18,
                5..18
            ]
        );
        assert_eq!(
            steps.last(),
            Some(&within(&starts, Newest::Bottom, 1000.0, 300.0, MARGIN))
        );
    }

    /// A thread of messages 700 tall, newest on top, opened at its top in
    /// a view 900 tall: the two newest at once, reaching 1125 down, then
    /// the older ones down to the margin's end at 2250, one a frame.
    #[test]
    fn a_list_opened_at_its_newest_draws_the_older_ones_a_frame_at_a_time() {
        let starts = summed(&[700.0; 10]);
        let steps = steps(&starts, Newest::Top, view(0.0, 900.0));
        assert_eq!(steps, [8..10, 7..10, 6..10]);
    }

    /// Items drawn stay drawn while they are within the margin; a view
    /// moved past them draws only what is near it.
    #[test]
    fn items_drawn_stay_drawn_while_within_the_margin() {
        let starts = summed(&[100.0; 100]);
        // The margin full at 1000, scrolled to 1050: near the view are 9
        // to 14, the margin is 600 to 1800, and item 5 is out of it.
        assert_eq!(
            drawn(&starts, Newest::Bottom, view(1050.0, 300.0), &(5..18)),
            6..18
        );
        // Scrolled to 5000: none of them is near.
        assert_eq!(
            drawn(&starts, Newest::Bottom, view(5000.0, 300.0), &(6..18)),
            49..54
        );
        // Those drawn join up with those near the view, or are left.
        assert_eq!(
            drawn(&starts, Newest::Bottom, view(1000.0, 300.0), &(14..18)),
            9..18
        );
        assert_eq!(
            drawn(&starts, Newest::Bottom, view(1000.0, 300.0), &(15..18)),
            9..14
        );
        // Until the scroller says how tall the view is, none.
        let unknown = View {
            top: 1000.0,
            height: None,
        };
        assert_eq!(drawn(&starts, Newest::Bottom, unknown, &(5..18)), 0..0);
    }

    /// A list in a scroller 300 tall, items 100 tall, as a screen draws
    /// one.
    #[allow(non_snake_case)]
    fn Scrolled(runtime: tokio::runtime::Handle) -> Element {
        let items = use_memo(|| items(&[100.0; 20]));
        let window = use_list_window(items, Newest::Bottom, runtime);
        rsx! {
            div {
                style: "height: 300px; overflow-y: scroll",
                onscroll: move |event: Event<ScrollData>| window.scrolled(event.scroll_top()),
                onresize: move |event: Event<ResizeData>| {
                    if let Ok(size) = event.get_border_box_size() {
                        window.viewed(size.height);
                    }
                },
                Windowed {
                    window,
                    item: move |_| rsx! { div { class: "item", style: "height: 100px" } },
                }
            }
        }
    }

    /// In a document, the first frame draws the items near the view, 0 to
    /// 375, and each frame after one more of the margin, which reaches
    /// 750: never more than one a frame, though a frame lays out again as
    /// its items say their sizes.
    #[test]
    fn a_document_draws_its_margin_one_item_a_frame() {
        use blitz_dom::Document as _;
        use blitz_traits::shell::{ColorScheme, Viewport};
        use dioxus_native::{DioxusDocument, DocumentConfig};

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        // Not entered: the window's thread has no reactor.
        let mut doc = DioxusDocument::new(
            VirtualDom::new_with_props(Scrolled, runtime.handle().clone()),
            DocumentConfig {
                viewport: Some(Viewport::new(400, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let frame = |doc: &mut DioxusDocument| {
            doc.poll(None);
            doc.resolve_and_settle(0.0, None);
            doc.inner().query_selector_all(".item").unwrap().len()
        };
        let mut drawn = vec![frame(&mut doc)];
        for _ in 0..6 {
            std::thread::sleep(QUIET * 5);
            drawn.push(frame(&mut doc));
        }
        assert_eq!(drawn, [4, 5, 6, 7, 8, 8, 8]);
    }

    #[test]
    fn an_empty_list_draws_nothing() {
        let starts = summed(&[]);
        assert_eq!(within(&starts, Newest::Bottom, 0.0, 300.0, MARGIN), 0..0);
        assert_eq!(within(&starts, Newest::Top, 0.0, 300.0, MARGIN), 0..0);
        assert_eq!(steps(&starts, Newest::Top, view(0.0, 300.0)), [0..0]);
    }
}

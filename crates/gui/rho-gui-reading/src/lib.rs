//! Reading a screen's laid-out text with the keys (`window.Screen`'s
//! `Read` surface): its items as a whole first, and the exact letters of
//! one of them only once the user steps into it. The text stays the
//! page's HTML; the reader moves over it as laid out.
//!
//! A screen hands the reader its scrolling element and each item of it
//! (a region, such as a message), and passes it the `NOR` keys it does
//! not take itself. The focus ([`Focus`]) is above the regions, where a
//! thread has its draft, or on one region: `j` and `k` step from region
//! to region, scrolling through one taller than the window first; `h`
//! and `l` step a strip of columns in it sideways a column at a time; `y`
//! copies it whole and `>` quotes it whole; `/`, `?`, `n` and `N` search
//! every region and land on the one holding the match. `enter` steps
//! into the focused region: a read-only Helix point and selection, with
//! its motions, `/`, `y` and `>`, that never leave it, for `j` off a
//! column's last line goes on in the next column; `escape` steps back
//! out onto the region.
//!
//! ```ignore
//! let reader = use_reader(Some(Callback::new(|quote: Quote| ...)));
//! rsx! { div { onmounted: move |e| reader.scroller(e.data()), ...
//!     div { onmounted: move |e| reader.region(key.clone(), e.data()), ... } } }
//! ```
//!
//! A screen that draws only the regions near the view (a
//! `rho_gui_frame::ListWindow`) tells the reader of all of them
//! ([`Reader::list`]): a key that reaches a region not in the page, such
//! as `G`, `j` past the last drawn or a search, has it mounted first and
//! acts once it is laid out.
//!
//! Each key is acted on once the window is done dispatching it, in the
//! order typed: the page's layout cannot be read while a key is being
//! dispatched. So [`Reader::focus`] says where the focus was after the
//! keys already acted on, and [`Reader::busy`] that some still wait.

mod motion;
mod page;

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use blitz_dom::util::ToColorColor as _;
use blitz_dom::{BaseDocument, CopyStyleGetters as _, Node, NodeId, ScrollBehavior, TextHighlight};
use blitz_traits::shell::ShellProvider;
use dioxus_native::NodeHandle;
use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use motion::{EDGE, Find, Object, Selection};
use page::{At, Page};
use peniko::Color;
use rho_gui_editor::{Register, Registers, use_registers};
use rho_gui_frame::{Frame, Keyed, Prompt, search, use_frame, use_here, use_shown_effect};

/// The selection, and every `/` match: `design.search match`, under the
/// text's own colour.
const MATCH: [f32; 3] = [0.35, 0.085, 85.0];
/// The point: a block in the colour of the letter under it, as gpui's
/// editors drew their cursor, with the letter in the `design.reading
/// surface`; a block of `design.point` where it has no letter.
const POINT: [f32; 3] = [0.78, 0.012, 95.0];
const POINT_TEXT: [f32; 3] = [0.23, 0.018, 150.0];

/// How long the reader waits for a page to be laid out before it acts
/// on a key, a frame at a time.
const LAYOUT_WAIT: std::time::Duration = std::time::Duration::from_millis(16);
const LAYOUT_WAITS: usize = 60;

/// How many regions one act mounts, one after another, before it acts on
/// the page as it is: a search whose model text matches where the page's
/// does not walks on to the next region that matches.
const MOUNTS: usize = 8;

/// The highlight sets the reader paints, matches under the selection.
/// Each reader's highlight sets: the page holds the sets of every
/// screen kept mounted, and one reader must not clear another's.
#[derive(Clone, Debug)]
struct Sets {
    found: String,
    selected: String,
}

impl Sets {
    fn new() -> Self {
        static READERS: AtomicU64 = AtomicU64::new(0);
        let reader = READERS.fetch_add(1, Ordering::Relaxed);
        Sets {
            found: format!("reader {reader} found"),
            selected: format!("reader {reader} selected"),
        }
    }
}

/// `>` on a selection in one region: its lines, each with `> ` in front.
#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    pub text: String,
    pub lines: usize,
}

/// Every region of a screen that mounts only some of them, in reading
/// order, as its model holds them ([`Reader::list`]).
pub trait Listed {
    /// How many regions there are, in the page or not.
    fn len(&self) -> usize;
    /// The key of the region at `index`.
    fn key(&self, index: usize) -> String;
    /// Where the region `key` is among them.
    fn index(&self, key: &str) -> Option<usize>;
    /// The region's words as the model holds them, for a search and a
    /// yank to reach regions not in the page. They may differ from the
    /// page's, such as Markdown's `**` around a bold word.
    fn text(&self, index: usize) -> String;
    /// A stamp of the region's words at `index`: regions with the same
    /// stamp have the same words, and a region's stamp changes whenever
    /// [`Listed::text`] would answer otherwise. A search counts its
    /// matches once for each stamp.
    fn stamp(&self, index: usize) -> u64;
    /// Puts the region at `index` and those around it in the page.
    /// Answers how far down the scroller it is thought to start, to
    /// scroll there before it is laid out; `None` leaves the scroll.
    fn mount(&self, index: usize) -> Option<f64>;
}

/// Where the reader's focus is: which item, and whether the user stepped
/// into it.
#[derive(Clone, Debug, Default, PartialEq, Eq, senax_encoder::Encode, senax_encoder::Decode)]
pub enum Focus {
    /// Above every region, where a thread has its draft.
    #[default]
    Above,
    /// On the region of this key, as a whole.
    On(String),
    /// Stepped into the region of this key (`enter`): the point and the
    /// selection are on its letters and stay in it.
    In(String),
}

impl Focus {
    /// The key of the region it is on or in; `None` above them.
    pub fn region(&self) -> Option<&str> {
        match self {
            Focus::Above => None,
            Focus::On(key) | Focus::In(key) => Some(key),
        }
    }

    /// Whether the user stepped into a region.
    pub fn inside(&self) -> bool {
        matches!(self, Focus::In(_))
    }

    /// Where `enter` steps to: into the region it is on.
    fn stepped_in(&self) -> Option<Focus> {
        self.region().map(|key| Focus::In(key.to_owned()))
    }

    /// Where `escape` steps back out to: onto the region it is in.
    fn stepped_out(&self) -> Option<Focus> {
        self.region().map(|key| Focus::On(key.to_owned()))
    }
}

/// Where a key moves the point inside a region.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    Left,
    Right,
    Down,
    Up,
    WordStart {
        big: bool,
    },
    WordEnd {
        big: bool,
    },
    WordBack {
        big: bool,
    },
    Line,
    LineStart,
    LineEnd,
    FirstLetter,
    All,
    /// `gg`: the first line.
    FirstLine,
    /// `G`, `ge`: the last line.
    LastLine,
    /// `f`, `t`, `F`, `T` and their letter.
    Find {
        find: Find,
        target: char,
    },
    /// `mi`, `ma` and their object.
    Object {
        object: Object,
        around: bool,
    },
    /// `}` (`forward`) and `{`: the next paragraph's start, or this one's.
    Paragraph {
        forward: bool,
    },
    /// `mm`: the bracket that pairs with the one at or after the point.
    Bracket,
}

/// A key that waits for the key after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    /// `g`.
    Goto,
    /// `f`, `t`, `F`, `T`: the letter to find.
    Find(Find),
    /// `m`: `i` or `a`.
    Match,
    /// `mi`, `ma`: the object.
    Object { around: bool },
    /// `z`: where the point's line goes in the window.
    View,
    /// `"`: the key naming the register `y` keeps the letters in.
    Register,
}

/// How far a scroll key moves the window over the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scroll {
    /// `ctrl-d`, `ctrl-u`: half the window; the point keeps its place in
    /// it.
    Half,
    /// `ctrl-f`, `ctrl-b`: this many windows, each a line short, so a
    /// line stays in sight.
    Windows(usize),
    /// `ctrl-e`, `ctrl-y`: this many lines.
    Lines(usize),
}

/// `zt`, `zz`, `zb`: where in the window the point's line goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Align {
    Top,
    Center,
    Bottom,
}

/// How a [`Reader::search`] ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchEnd {
    /// The point stays on the match.
    OnMatch,
    /// The point goes back to where it began, and `n` and `N` go on
    /// from there: the screen found the first match outside the reader,
    /// as a thread finds it in its draft.
    Aside,
    /// The point goes back to where it began, nothing lit.
    Dropped,
}

/// What a key asks of the reader.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    /// `j` (`down`) or `k` on the regions as items: through the one the
    /// focus is on while it goes on past the window's edge, then to the
    /// next; `k` from the first goes above them.
    Item {
        down: bool,
        count: usize,
    },
    /// `h` or `l` (`right`) on a region: its strip of columns a column
    /// sideways.
    Column {
        right: bool,
        count: usize,
    },
    /// `gg` on the items: above the regions.
    Top,
    /// `G` on the items: the last region.
    Last,
    /// `enter`: into the region the focus is on.
    Enter,
    /// `escape` inside a region: back out onto it.
    Out,
    /// `y` on an item: all of it, into the register named before it or
    /// the clipboard.
    YankItem(Register),
    /// `>` on an item: all of it.
    QuoteItem,
    /// Inside a region: the point moves.
    Move(Motion, usize),
    Collapse,
    Flip,
    /// The window moves, not the focus, unless the window leaves it
    /// behind: then it goes to what is nearest in the window.
    Scroll {
        by: Scroll,
        down: bool,
    },
    /// The window moves so the point's line is at its top, middle or
    /// foot.
    Align(Align),
    /// A search as typed: lit, and the focus on the match nearest after
    /// where it started.
    Search {
        query: String,
        backward: bool,
    },
    /// The search was answered: it stays where it is.
    Commit,
    /// The regions a search has not counted yet are counted, a frame's
    /// share at a time, and the echo says the count once it is whole.
    Tally,
    /// The search was asked no more: back to where it started. `kept`
    /// keeps the query, lit, for `n` and `N`.
    Restore {
        kept: bool,
    },
    Next {
        backward: bool,
        count: usize,
    },
    /// `*`: search for the selection.
    SearchSelection,
    /// `y` inside a region, into the register named before it or the
    /// clipboard.
    Yank(Register),
    /// `>` inside a region: the lines the selection touches.
    Quote,
    /// `escape` on the items: the matches unlit.
    Clear,
    /// [`Reader::to`].
    To(String),
    /// [`Reader::show`].
    Show(bool),
    /// [`Reader::back`].
    Back(Left),
    /// `v`: motions extend the selection, or no longer do.
    Extend,
    /// `V` (`shift-v`): motions extend the selection by whole lines, or no
    /// longer do.
    ExtendLine,
    /// [`Reader::redraw`].
    Redraw,
    /// [`Reader::click`].
    Click {
        region: String,
        x: f32,
        y: f32,
    },
    /// Scrolled: the region at the window's top is noted, for
    /// [`Act::Hold`].
    Note,
    /// [`Reader::hold`].
    Hold,
}

impl Act {
    /// Whether it can move the point. Those that follow the page as it is
    /// laid out or scrolled do not.
    fn moves(&self) -> bool {
        !matches!(self, Self::Redraw | Self::Note | Self::Hold | Self::Tally)
    }
}

/// What a key is to the reader.
#[derive(Debug, PartialEq)]
enum Took {
    Act(Act),
    /// `/` or `?`: ask what to find.
    Ask {
        backward: bool,
    },
    /// It waits for the key after it, or counts.
    Waits,
    /// Not the reader's.
    Not,
}

/// A key on the items: the focus above them or on one.
fn item_key(
    state: &mut State,
    waiting: Option<Pending>,
    character: Option<&str>,
    pending: Option<usize>,
    key: &KeyboardData,
    ctrl: bool,
    focus: &Focus,
) -> Took {
    let count = pending.unwrap_or(1);
    let on = matches!(focus, Focus::On(_));
    if let Some(waiting) = waiting {
        return match (waiting, character) {
            (Pending::Goto, Some("g")) => Took::Act(Act::Top),
            (Pending::Register, _) => {
                state.register = character
                    .and_then(|c| c.chars().next())
                    .and_then(Register::named);
                // The count goes on to the key after the register.
                state.count = pending;
                Took::Waits
            }
            _ => Took::Waits,
        };
    }
    if let Some(digit) = character.and_then(|c| c.parse::<usize>().ok())
        && (digit > 0 || pending.is_some())
        && on
    {
        state.count = Some(pending.unwrap_or(0) * 10 + digit);
        return Took::Waits;
    }
    let alt = key.modifiers().contains(Modifiers::ALT);
    let act = match (key.key(), ctrl, alt) {
        (Key::Named(NamedKey::ArrowDown), _, _) => Act::Item { down: true, count },
        (Key::Named(NamedKey::ArrowUp), _, _) => Act::Item { down: false, count },
        (Key::Named(NamedKey::ArrowLeft), _, _) if on => Act::Column {
            right: false,
            count,
        },
        (Key::Named(NamedKey::ArrowRight), _, _) if on => Act::Column { right: true, count },
        (Key::Named(NamedKey::Escape), _, _) => Act::Clear,
        (Key::Named(NamedKey::Enter), false, false) if on => Act::Enter,
        (Key::Character(c), true, false) => match scroll_key(&c, count) {
            Some(act) => act,
            None => return Took::Not,
        },
        (Key::Character(c), false, false) => match c.as_str() {
            "j" => Act::Item { down: true, count },
            "k" => Act::Item { down: false, count },
            "h" if on => Act::Column {
                right: false,
                count,
            },
            "l" if on => Act::Column { right: true, count },
            "G" => Act::Last,
            "g" => {
                state.pending = Some(Pending::Goto);
                return Took::Waits;
            }
            "n" => Act::Next {
                backward: false,
                count,
            },
            "N" => Act::Next {
                backward: true,
                count,
            },
            "y" if on => Act::YankItem(state.register.take().unwrap_or(Register::Clipboard)),
            "\"" if on => {
                state.pending = Some(Pending::Register);
                state.count = pending;
                return Took::Waits;
            }
            ">" if on => Act::QuoteItem,
            "/" | "?" => return Took::Ask { backward: c == "?" },
            _ => return Took::Not,
        },
        _ => return Took::Not,
    };
    Took::Act(act)
}

/// `ctrl-d`, `ctrl-u`, `ctrl-f`, `ctrl-b`, `ctrl-e` and `ctrl-y`, on the
/// items or inside one.
fn scroll_key(c: &str, count: usize) -> Option<Act> {
    let (by, down) = match c {
        "d" => (Scroll::Half, true),
        "u" => (Scroll::Half, false),
        "f" => (Scroll::Windows(count), true),
        "b" => (Scroll::Windows(count), false),
        "e" => (Scroll::Lines(count), true),
        "y" => (Scroll::Lines(count), false),
        _ => return None,
    };
    Some(Act::Scroll { by, down })
}

/// A key inside a region: Helix's, read-only.
fn inside_key(
    state: &mut State,
    waiting: Option<Pending>,
    character: Option<&str>,
    pending: Option<usize>,
    key: &KeyboardData,
    ctrl: bool,
    alt: bool,
) -> Took {
    // One `escape` steps out, whatever waits: a letter for `f`, the
    // selection `v` left.
    if key.key() == Key::Named(NamedKey::Escape) {
        return Took::Act(Act::Out);
    }
    let count = pending.unwrap_or(1);
    if let Some(waiting) = waiting {
        let letter = character.and_then(|c| c.chars().next());
        let act = match (waiting, character) {
            (Pending::Goto, Some("g")) => Act::Move(Motion::FirstLine, 1),
            (Pending::Goto, Some("e")) => Act::Move(Motion::LastLine, 1),
            (Pending::Goto, Some("h")) => Act::Move(Motion::LineStart, 1),
            (Pending::Goto, Some("l")) => Act::Move(Motion::LineEnd, 1),
            (Pending::Goto, Some("s")) => Act::Move(Motion::FirstLetter, 1),
            // The point goes by drawn line already.
            (Pending::Goto, Some("j")) => Act::Move(Motion::Down, count),
            (Pending::Goto, Some("k")) => Act::Move(Motion::Up, count),
            (Pending::Find(find), Some(_)) => {
                let motion = Motion::Find {
                    find,
                    target: letter.expect("a character has a letter"),
                };
                state.last_find = Some(motion);
                Act::Move(motion, count)
            }
            (Pending::Match, Some("m")) => Act::Move(Motion::Bracket, 1),
            (Pending::Match, Some("i")) => {
                state.pending = Some(Pending::Object { around: false });
                return Took::Waits;
            }
            (Pending::Match, Some("a")) => {
                state.pending = Some(Pending::Object { around: true });
                return Took::Waits;
            }
            (Pending::Object { around }, Some(c)) => match Object::of(c) {
                Some(object) => Act::Move(Motion::Object { object, around }, 1),
                None => return Took::Waits,
            },
            (Pending::View, Some("t")) => Act::Align(Align::Top),
            (Pending::View, Some("z")) => Act::Align(Align::Center),
            (Pending::View, Some("b")) => Act::Align(Align::Bottom),
            (Pending::Register, _) => {
                state.register = letter.and_then(Register::named);
                // The count goes on to the key after the register.
                state.count = pending;
                return Took::Waits;
            }
            _ => return Took::Waits,
        };
        return Took::Act(act);
    }
    if let Some(digit) = character.and_then(|c| c.parse::<usize>().ok())
        && (digit > 0 || pending.is_some())
    {
        state.count = Some(pending.unwrap_or(0) * 10 + digit);
        return Took::Waits;
    }
    let act = match (key.key(), ctrl, alt) {
        (Key::Named(NamedKey::ArrowLeft), _, _) => Act::Move(Motion::Left, count),
        (Key::Named(NamedKey::ArrowRight), _, _) => Act::Move(Motion::Right, count),
        (Key::Named(NamedKey::ArrowDown), _, _) => Act::Move(Motion::Down, count),
        (Key::Named(NamedKey::ArrowUp), _, _) => Act::Move(Motion::Up, count),
        (Key::Named(NamedKey::Home), _, _) => Act::Move(Motion::LineStart, 1),
        (Key::Named(NamedKey::End), _, _) => Act::Move(Motion::LineEnd, 1),
        (Key::Character(c), true, false) => match scroll_key(&c, count) {
            Some(act) => act,
            None => return Took::Not,
        },
        (Key::Character(c), false, true) if c == ";" => Act::Flip,
        // `alt-.`: the last `f`, `t`, `F` or `T` again.
        (Key::Character(c), false, true) if c == "." => match state.last_find {
            Some(motion) => Act::Move(motion, count),
            None => return Took::Waits,
        },
        (Key::Character(c), false, false) => match c.as_str() {
            "h" => Act::Move(Motion::Left, count),
            "l" => Act::Move(Motion::Right, count),
            "j" => Act::Move(Motion::Down, count),
            "k" => Act::Move(Motion::Up, count),
            "w" => Act::Move(Motion::WordStart { big: false }, count),
            "e" => Act::Move(Motion::WordEnd { big: false }, count),
            "b" => Act::Move(Motion::WordBack { big: false }, count),
            "W" => Act::Move(Motion::WordStart { big: true }, count),
            "E" => Act::Move(Motion::WordEnd { big: true }, count),
            "B" => Act::Move(Motion::WordBack { big: true }, count),
            "x" => Act::Move(Motion::Line, count),
            "^" => Act::Move(Motion::FirstLetter, 1),
            "}" => Act::Move(Motion::Paragraph { forward: true }, count),
            "{" => Act::Move(Motion::Paragraph { forward: false }, count),
            "%" => Act::Move(Motion::All, 1),
            "G" => Act::Move(Motion::LastLine, 1),
            "g" => {
                state.pending = Some(Pending::Goto);
                // For the key that ends it, as `3gj`.
                state.count = pending;
                return Took::Waits;
            }
            "z" => {
                state.pending = Some(Pending::View);
                return Took::Waits;
            }
            "f" | "t" | "F" | "T" | "m" => {
                state.pending = Some(match c.as_str() {
                    "f" => Pending::Find(Find::To),
                    "t" => Pending::Find(Find::Till),
                    "F" => Pending::Find(Find::BackTo),
                    "T" => Pending::Find(Find::BackTill),
                    _ => Pending::Match,
                });
                // The count is for the key that ends it.
                state.count = pending;
                return Took::Waits;
            }
            "v" => Act::Extend,
            "V" => Act::ExtendLine,
            ";" => Act::Collapse,
            "n" => Act::Next {
                backward: false,
                count,
            },
            "N" => Act::Next {
                backward: true,
                count,
            },
            "*" => Act::SearchSelection,
            "y" => Act::Yank(state.register.take().unwrap_or(Register::Clipboard)),
            "\"" => {
                state.pending = Some(Pending::Register);
                state.count = pending;
                return Took::Waits;
            }
            ">" => Act::Quote,
            "/" | "?" => return Took::Ask { backward: c == "?" },
            _ => return Took::Not,
        },
        _ => return Took::Not,
    };
    Took::Act(act)
}

/// A letter as kept between keys: by its region's key, so it stays put
/// as the page is drawn again.
#[derive(Clone, Debug, PartialEq, senax_encoder::Encode, senax_encoder::Decode)]
struct Spot {
    region: String,
    /// Which of the region's roots.
    root: usize,
    offset: usize,
}

#[derive(Clone, Debug, PartialEq, senax_encoder::Encode, senax_encoder::Decode)]
struct Kept {
    anchor: Spot,
    head: Spot,
}

/// Where the reader was left ([`Reader::left`]): the focus and the
/// selection, by the keys of their regions, and how far the regions were
/// scrolled, by the region then at the top of the window where there was
/// one. It is kept by region keys alone, so a screen may keep it across
/// a restart and put it back once the same regions are listed.
#[derive(Clone, Debug, PartialEq, senax_encoder::Encode, senax_encoder::Decode)]
pub struct Left {
    focus: Focus,
    selection: Option<Kept>,
    scrolled: f64,
    /// The region at the top of the window, and how far below the
    /// window's top it started: the regions above it may be drawn at
    /// heights other than they were, as a screen that mounts only some
    /// of its regions has them estimated.
    held: Option<(String, f64)>,
}

struct State {
    regions: Vec<(String, Rc<MountedData>)>,
    scroller: Option<Rc<MountedData>>,
    /// The point and the selection, in the region the focus is in, or, on
    /// a region, where a search landed in it.
    selection: Option<Kept>,
    /// Where `j` and `k` keep the point across the lines.
    column: Option<f32>,
    /// A key waiting for the key after it.
    pending: Option<Pending>,
    count: Option<usize>,
    /// The register `"` named for the next `y`; any other act drops it.
    register: Option<Register>,
    /// The last `f`, `t`, `F` or `T` and its letter, for `alt-.`.
    last_find: Option<Motion>,
    /// The last search, for `n` and `N`.
    search: Option<(String, bool)>,
    /// Where the point was as a search started, for `escape`.
    before_search: Option<(Focus, Option<Kept>)>,
    /// The point and selection are not drawn ([`Reader::show`]).
    hidden: bool,
    /// How far the scroller is scrolled ([`Reader::scrolled`]).
    scrolled: f64,
    sets: Sets,
    /// An [`Act::Redraw`] waits in the queue.
    redraw_queued: bool,
    /// An [`Act::Hold`] waits in the queue.
    hold_queued: bool,
    /// A redraw or a hold was asked for while the screen was hidden: both
    /// are done as it comes back into view.
    behind: bool,
    /// The region every act waits for ([`Reader::await_region`]).
    awaited: Option<String>,
    /// The region at the top of the window as last scrolled, and how far
    /// below the window's top it starts ([`Reader::hold`]).
    held: Option<(String, f64)>,
    /// Every region, mounted or not ([`Reader::list`]).
    listed: Option<Rc<dyn Listed>>,
    /// A search went on past the page and mounted the region at this
    /// index: the act done again goes on from there, not from the point.
    sought: Option<usize>,
    /// The last search's count, region by region.
    tally: Tally,
    /// `V` (`shift-v`): extending by whole lines rather than letters.
    linewise: bool,
}

impl State {
    /// Nothing selected or waiting, above every region.
    fn new() -> Self {
        State {
            regions: Vec::new(),
            scroller: None,
            selection: None,
            column: None,
            pending: None,
            count: None,
            register: None,
            last_find: None,
            search: None,
            before_search: None,
            hidden: false,
            scrolled: 0.0,
            sets: Sets::new(),
            redraw_queued: false,
            hold_queued: false,
            behind: false,
            awaited: None,
            held: None,
            listed: None,
            sought: None,
            tally: Tally::default(),
            linewise: false,
        }
    }
}

/// One screen's reader. Cheap to copy.
#[derive(Clone, Copy)]
pub struct Reader {
    state: CopyValue<Rc<RefCell<State>>>,
    acts: CopyValue<UnboundedSender<Act>>,
    /// Told as the region [`Reader::await_region`] names mounts, so the
    /// waiting act goes before the frame is drawn.
    mounts: CopyValue<UnboundedSender<()>>,
    /// Where the focus is.
    focus: Signal<Focus>,
    /// `v`: motions move the point and keep the anchor.
    extending: Signal<bool>,
    /// The regions are scrolled to their top ([`Reader::at_top`]).
    at_top: Signal<bool>,
    /// How many acts that can move the point wait in `acts`: until they
    /// are acted on, where the point will be is not known
    /// ([`Reader::busy`]).
    moving: Signal<usize>,
    /// The window's registers, which `y` keeps the letters in.
    registers: CopyValue<Registers>,
    frame: Frame,
}

/// Makes the reader of the component calling it. `quote` takes what `>`
/// quotes; without it `>` is not the reader's.
pub fn use_reader(quote: Option<Callback<Quote>>) -> Reader {
    let frame = use_frame();
    let here = use_here();
    let registers = use_registers();
    let reader = use_hook(move || {
        let (acts, mut queue) = unbounded();
        let (mounts, mut mounted) = unbounded();
        let reader = Reader {
            state: CopyValue::new(Rc::new(RefCell::new(State::new()))),
            acts: CopyValue::new(acts),
            mounts: CopyValue::new(mounts),
            focus: Signal::new(Focus::Above),
            extending: Signal::new(false),
            at_top: Signal::new(true),
            moving: Signal::new(0),
            registers: CopyValue::new(registers),
            frame,
        };
        let clipboard = try_consume_context::<Arc<dyn ShellProvider>>();
        spawn(async move {
            while let Some(act) = queue.next().await {
                // A hidden screen is not drawn: what follows its layout is
                // done as it comes back into view.
                if !act.moves() && !here.shown() {
                    reader.set_aside(&act);
                    continue;
                }
                let moves = act.moves();
                let mut next = Some(act);
                // An act that mounted a region it reaches is done again once
                // that is laid out; a search that walks on past regions whose
                // page text differs from their model's stops after a few.
                for _ in 0..=MOUNTS {
                    let Some(act) = next.take() else {
                        break;
                    };
                    // A screen just made or brought back into view is laid
                    // out on the next frame: its regions have no text until
                    // then.
                    for _ in 0..LAYOUT_WAITS {
                        if reader.laid_out() {
                            break;
                        }
                        // Made on the runtime: the window's thread has no
                        // reactor.
                        let wait = frame
                            .runtime()
                            .spawn(async { tokio::time::sleep(LAYOUT_WAIT).await });
                        let _ = futures::future::select(wait, mounted.next()).await;
                    }
                    // Waited for, or waited on long enough.
                    reader.state.read().borrow_mut().awaited = None;
                    next = reader.act(act, quote, clipboard.as_deref());
                }
                reader.state.read().borrow_mut().sought = None;
                if moves {
                    let mut moving = reader.moving;
                    moving -= 1;
                }
            }
        });
        reader
    });
    use_shown_effect(move || {
        let behind = std::mem::take(&mut reader.state.read().borrow_mut().behind);
        if behind {
            // Scrolled first, so the matches lit are those in the window.
            reader.hold();
            reader.redraw();
        }
    });
    // The page keeps no highlight of a reader that is gone.
    use_drop(move || {
        if let Some(handle) = reader.handle() {
            let sets = reader.state.read().borrow().sets.clone();
            dioxus_vdom::spawn_forever(async move {
                let mut doc = handle.doc_mut();
                doc.set_text_highlights(&sets.selected, Vec::new());
                doc.set_text_highlights(&sets.found, Vec::new());
            });
        }
    });
    reader
}

impl Reader {
    /// The element that scrolls the regions, from its `onmounted`.
    pub fn scroller(&self, element: Rc<MountedData>) {
        self.state.read().borrow_mut().scroller = Some(element);
    }

    /// Every region, for a screen that mounts only those near the view: a
    /// key reaching one not in the page mounts it first.
    pub fn list(&self, listed: Rc<dyn Listed>) {
        self.state.read().borrow_mut().listed = Some(listed);
    }

    /// How far the scroller is scrolled, from its `onscroll`, for
    /// [`Reader::left`]; a search lights the matches it brings in.
    pub fn scrolled(&self, top: f64) {
        let searching = {
            let state = self.state.read().clone();
            let mut state = state.borrow_mut();
            state.scrolled = top;
            state.search.is_some()
        };
        self.note_top(top);
        self.queue(Act::Note);
        // The matches it scrolled to are lit.
        if searching {
            self.redraw();
        }
    }

    /// Keeps the region at the top of the window where it is as regions
    /// are added or grow above it, as a scrolled thread stays put when a
    /// message lands above. Called as they change; a thread opening
    /// resizes every message, so one hold waiting is enough.
    pub fn hold(&self) {
        let state = self.state.read().clone();
        if std::mem::replace(&mut state.borrow_mut().hold_queued, true) {
            return;
        }
        self.queue(Act::Hold);
    }

    /// Whether acts it was asked for, such as a key's, wait to be done:
    /// until they are, where the point will be is not known. Reading it
    /// subscribes to its changes.
    pub fn busy(&self) -> bool {
        (self.moving)() > 0
    }

    /// Whether the regions are scrolled to their top. Reading it
    /// subscribes to its changes.
    pub fn at_top(&self) -> bool {
        (self.at_top)()
    }

    fn note_top(&self, scrolled: f64) {
        let at_top = scrolled <= 0.0;
        if *self.at_top.peek() != at_top {
            let mut signal = self.at_top;
            signal.set(at_top);
        }
    }

    /// Where the reader is now, for [`Reader::back`] on a later reader of
    /// the same regions.
    pub fn left(&self) -> Left {
        let state = self.state.read().clone();
        let state = state.borrow();
        Left {
            focus: self.focus.peek().clone(),
            selection: state.selection.clone(),
            scrolled: state.scrolled,
            held: state.held.clone(),
        }
    }

    /// Puts the focus, the selection and the scroll back where `left`
    /// says, when the region the focus was on is still here; otherwise
    /// the focus stays above the regions.
    pub fn back(&self, left: Left) {
        self.queue(Act::Back(left));
    }

    /// A region the focus steps through, from its `onmounted`; its key
    /// names it to [`Reader::focus`] and [`Reader::to`].
    pub fn region(&self, key: String, element: Rc<MountedData>) {
        let state = self.state.read().clone();
        let mut state = state.borrow_mut();
        state.regions.retain(|(kept, _)| *kept != key);
        if state.awaited.as_ref() == Some(&key) {
            let _ = self.mounts.read().unbounded_send(());
        }
        state.regions.push((key, element));
    }

    /// Where the focus is. Reading it subscribes to its changes.
    pub fn focus(&self) -> Focus {
        (self.focus)()
    }

    /// The key of the region the focus is on or in; `None` above them
    /// all. Reading it subscribes to its changes.
    pub fn focused(&self) -> Option<String> {
        self.focus.read().region().map(str::to_owned)
    }

    /// A click at `(x, y)`, in viewport pixels, in the region `key`: the
    /// user steps into it, the point on the letter there.
    pub fn click(&self, key: String, x: f32, y: f32) {
        self.queue(Act::Click { region: key, x, y });
    }

    /// Puts the focus on the region `key`.
    pub fn to(&self, key: String) {
        self.queue(Act::To(key));
    }

    /// Puts the focus above the regions, as on a thread's draft, and
    /// scrolls to the top.
    pub fn leave(&self) {
        self.queue(Act::Top);
    }

    /// `>`: quotes the region the focus is on whole, or inside it the
    /// lines the selection touches.
    pub fn quote(&self) {
        self.queue(match self.focus.peek().inside() {
            true => Act::Quote,
            false => Act::QuoteItem,
        });
    }

    /// Draws the point and the selection, or keeps them but draws neither,
    /// as while the user writes elsewhere on the screen.
    pub fn show(&self, shown: bool) {
        self.queue(Act::Show(shown));
    }

    /// Whether a key waits for the one after it, such as `g` or `f`.
    pub fn pending(&self) -> bool {
        self.state.read().borrow().pending.is_some()
    }

    /// Whether motions extend the selection (`v`), as the mode word says
    /// with `SEL`. Reading it subscribes to its changes.
    pub fn extending(&self) -> bool {
        (self.extending)()
    }

    fn extend(&self, on: bool) {
        if *self.extending.peek() != on {
            let mut extending = self.extending;
            extending.set(on);
        }
    }

    /// A region was laid out again, as its `onresize` says: the point and
    /// the matches are drawn on its text as it is now.
    /// A thread opening resizes every message: one redraw waiting is
    /// enough.
    pub fn redraw(&self) {
        let state = self.state.read().clone();
        if std::mem::replace(&mut state.borrow_mut().redraw_queued, true) {
            return;
        }
        self.queue(Act::Redraw);
    }

    /// A key in `NOR` the screen does not take itself.
    pub fn key(&self, key: &KeyboardData) -> Keyed {
        // A modifier pressed on its way to a letter, such as the shift of
        // `f(`, leaves a key that waits waiting.
        if let Key::Named(
            NamedKey::Shift
            | NamedKey::Control
            | NamedKey::Alt
            | NamedKey::AltGraph
            | NamedKey::Meta
            | NamedKey::CapsLock,
        ) = key.key()
        {
            return Keyed::Passed;
        }
        let ctrl = key.modifiers().contains(Modifiers::CONTROL);
        let alt = key.modifiers().contains(Modifiers::ALT);
        let focus = self.focus.peek().clone();
        let state = self.state.read().clone();
        let mut state = state.borrow_mut();
        let pending = state.count.take();
        let waiting = state.pending.take();
        let character = match key.key() {
            Key::Character(c) if !ctrl => Some(c),
            _ => None,
        };
        let took = match focus.inside() {
            true => inside_key(
                &mut state,
                waiting,
                character.as_deref(),
                pending,
                key,
                ctrl,
                alt,
            ),
            false => item_key(
                &mut state,
                waiting,
                character.as_deref(),
                pending,
                key,
                ctrl,
                &focus,
            ),
        };
        let act = match took {
            Took::Act(act) => act,
            Took::Ask { backward } => {
                drop(state);
                self.ask_search(backward);
                return Keyed::Handled;
            }
            Took::Waits => return Keyed::Handled,
            Took::Not => return Keyed::Passed,
        };
        if !matches!(act, Act::Yank(_) | Act::YankItem(_)) {
            state.register = None;
        }
        drop(state);
        if matches!(act, Act::Out | Act::Clear) {
            self.extend(false);
        }
        self.queue(act);
        Keyed::Handled
    }

    /// Leaves `act`, which follows the layout, until the screen is shown
    /// again ([`State::behind`]).
    fn set_aside(&self, act: &Act) {
        let state = self.state.read().clone();
        let mut state = state.borrow_mut();
        match act {
            Act::Redraw => state.redraw_queued = false,
            Act::Hold => state.hold_queued = false,
            _ => {}
        }
        // A hidden scroller noted nothing a hold needs.
        if !matches!(act, Act::Note | Act::Tally) {
            state.behind = true;
        }
    }

    /// Echoes which match of how many a search in a list `landing` is on,
    /// once every region is counted: a count longer than a frame's share
    /// goes on in the frames after, and is said when it is whole.
    fn say_count(
        &self,
        state: &mut State,
        listed: &dyn Listed,
        query: &str,
        landing: Option<Landing>,
    ) {
        state.tally.landing = None;
        let Some(landing) = landing else {
            self.frame.echo(search_said(query, None));
            return;
        };
        let until = std::time::Instant::now() + COUNT_FOR;
        match state.tally.counts(listed, query, until) {
            Some(counts) => self
                .frame
                .echo(search_said(query, landing.landed(listed, &counts))),
            None => {
                state.tally.landing = Some(landing);
                let (reader, frame) = (*self, self.frame);
                spawn(async move {
                    let _ = frame
                        .runtime()
                        .spawn(async {
                            tokio::time::sleep(std::time::Duration::from_millis(1)).await
                        })
                        .await;
                    reader.queue(Act::Tally);
                });
            }
        }
    }

    /// Queues `act`, to be acted on once the window is done with the key.
    fn queue(&self, act: Act) {
        if act.moves() {
            let mut moving = self.moving;
            moving += 1;
        }
        let _ = self.acts.read().unbounded_send(act);
    }

    /// A search, as `/` (or `?`, `backward`) types it, for a screen that
    /// asks for it itself: the matches of `query` lit and the point on
    /// the one nearest after where the point was as the search began.
    /// [`Reader::end_search`] ends it.
    pub fn search(&self, query: &str, backward: bool) {
        {
            let state = self.state.read().clone();
            let mut state = state.borrow_mut();
            if state.before_search.is_none() {
                state.before_search = Some((self.focus.peek().clone(), state.selection.clone()));
            }
        }
        self.queue(Act::Search {
            query: query.to_owned(),
            backward,
        });
    }

    /// Ends a [`Reader::search`].
    pub fn end_search(&self, end: SearchEnd) {
        self.queue(match end {
            SearchEnd::OnMatch => Act::Commit,
            SearchEnd::Aside => Act::Restore { kept: true },
            SearchEnd::Dropped => Act::Restore { kept: false },
        });
    }

    /// `/` or `?`: asks what to find, lighting the matches as it is typed.
    fn ask_search(&self, backward: bool) {
        {
            let state = self.state.read().clone();
            let mut state = state.borrow_mut();
            state.before_search = Some((self.focus.peek().clone(), state.selection.clone()));
        }
        let reader = *self;
        let question = if backward { "rsearch:" } else { "search:" };
        self.frame.ask(
            Prompt::new(
                question,
                |_| Vec::new(),
                move |_, line, _| {
                    reader.queue(Act::Search {
                        query: line,
                        backward,
                    });
                    reader.queue(Act::Commit);
                },
            )
            .on_typed(move |_, line| {
                reader.queue(Act::Search {
                    query: line.to_owned(),
                    backward,
                })
            })
            .on_cancel(move |_| reader.queue(Act::Restore { kept: false })),
        );
    }

    /// Whether the regions are laid out, or there are none. A screen out
    /// of view keeps the layout it last had, so one under a `display:
    /// none` is not. The newest region in the page is asked: regions
    /// mounted after the others, such as the older messages of a long
    /// thread, are laid out a frame later than they.
    fn laid_out(&self) -> bool {
        let Some(handle) = self.handle() else {
            return true;
        };
        let state = self.state.read().clone();
        let state = state.borrow();
        // The awaited region is in the page: laid out now, the act goes
        // before the frame draws the page without it.
        if let Some(awaited) = &state.awaited
            && state.regions.iter().any(|(key, _)| key == awaited)
        {
            handle.doc_mut().resolve(0.0);
        }
        let doc = handle.doc();
        let laid = |element: &Rc<MountedData>| {
            let node = doc.get_node(element.downcast::<NodeHandle>()?.node_id())?;
            Some(node.final_layout().size.height > 0.0 && displayed(&doc, node))
        };
        if let Some(awaited) = &state.awaited
            && !state
                .regions
                .iter()
                .find(|(key, _)| key == awaited)
                .and_then(|(_, element)| laid(element))
                .unwrap_or(false)
        {
            return false;
        }
        state
            .regions
            .iter()
            .rev()
            .find_map(|(_, element)| laid(element))
            .unwrap_or(true)
    }

    /// Holds every act until the region `key` is in the page and laid
    /// out, or a second has gone by: a screen about to mount more regions
    /// names the last of them, so no act sees only some. The act goes as
    /// the region mounts, before a frame draws the page.
    pub fn await_region(&self, key: String) {
        self.state.read().borrow_mut().awaited = Some(key);
    }

    /// The document, through any element the reader holds.
    fn handle(&self) -> Option<NodeHandle> {
        let state = self.state.read().clone();
        let state = state.borrow();
        let element = state
            .scroller
            .clone()
            .or_else(|| state.regions.first().map(|(_, element)| element.clone()))?;
        element.downcast::<NodeHandle>().cloned()
    }

    /// Acts on `act`; answers it again when it mounted a region it
    /// reaches, to be done once that is laid out.
    fn act(
        &self,
        act: Act,
        quote: Option<Callback<Quote>>,
        clipboard: Option<&dyn ShellProvider>,
    ) -> Option<Act> {
        if act == Act::Tally {
            let state = self.state.read().clone();
            let mut state = state.borrow_mut();
            if let (Some(listed), Some((query, _)), Some(landing)) = (
                state.listed.clone(),
                state.search.clone(),
                state.tally.landing.take(),
            ) {
                self.say_count(&mut state, listed.as_ref(), &query, Some(landing));
            }
            return None;
        }
        let handle = self.handle()?;
        let (mut regions, scroller) = {
            let state = self.state.read().clone();
            let state = state.borrow();
            let regions: Vec<(String, NodeId)> = state
                .regions
                .iter()
                .filter_map(|(key, element)| {
                    Some((key.clone(), element.downcast::<NodeHandle>()?.node_id()))
                })
                .collect();
            let scroller = state
                .scroller
                .as_ref()
                .and_then(|element| element.downcast::<NodeHandle>())
                .map(NodeHandle::node_id);
            (regions, scroller)
        };
        let mut doc = handle.doc_mut();
        // The regions a list let go of, as it moved its window, are not
        // the page's: their nodes may be gone or another's.
        let in_document = |node: NodeId| {
            doc.get_node(node)
                .is_some_and(|node| node.flags.is_in_document())
        };
        if regions.iter().any(|(_, node)| !in_document(*node)) {
            regions.retain(|(_, node)| in_document(*node));
            let state = self.state.read().clone();
            state.borrow_mut().regions.retain(|(_, element)| {
                element
                    .downcast::<NodeHandle>()
                    .is_some_and(|handle| in_document(handle.node_id()))
            });
        }
        if let Act::Note | Act::Hold = act {
            let scroller = scroller?;
            let state = self.state.read().clone();
            let mut state = state.borrow_mut();
            if act == Act::Hold {
                state.hold_queued = false;
            }
            if act == Act::Hold
                && let Some((key, was)) = state.held.clone()
            {
                // Laid out as it is now, not as it was last drawn.
                doc.resolve(0.0);
                hold_scrolled(&mut doc, &regions, scroller, &key, was);
            }
            state.held = top_region(&doc, &regions, scroller);
            return None;
        }
        let focus = self.focus.peek().clone();
        // Stepped into a region, the page is that region alone: no motion,
        // search or copy leaves it.
        let confined = match &focus {
            Focus::In(key)
                if !matches!(
                    act,
                    Act::Out | Act::To(_) | Act::Back(_) | Act::Click { .. } | Act::Top
                ) =>
            {
                Some(key.clone())
            }
            _ => None,
        };
        let all = self.state.read().borrow().listed.clone();
        let listed = match &confined {
            Some(key) => {
                regions.retain(|(kept, _)| kept == key);
                // Scrolled out of the page, it is mounted again first.
                if regions.is_empty()
                    && let Some(all) = &all
                    && let Some(index) = all.index(key)
                {
                    let state = self.state.read().clone();
                    mount(
                        &mut doc,
                        scroller,
                        all.as_ref(),
                        index,
                        &mut state.borrow_mut(),
                    );
                    return Some(act);
                }
                None
            }
            None => all,
        };
        let offset = |doc: &BaseDocument| {
            scroller
                .and_then(|scroller| doc.get_node(scroller))
                .map(|node| node.scroll_offset().y)
        };
        let was = offset(&doc);
        let window = scroller
            .and_then(|scroller| doc.get_client_bounding_rect(scroller))
            .map(|view| (view.y as f32, (view.y + view.height) as f32));
        // A scroll key scrolls first, so the page is read as it is then.
        let left = match act {
            Act::Scroll { by, down } => {
                self.scroll(&mut doc, &regions, listed.as_deref(), scroller, by, down)
            }
            _ => None,
        };
        // The acts on the items move the window, or a strip in it, before
        // the page is read.
        let mut stepped = None;
        match &act {
            &Act::Item { down, count } => {
                let (order, row) = {
                    let page = read_page(&doc, &regions, listed.as_deref());
                    let order: Vec<String> = page
                        .regions
                        .iter()
                        .map(|region| region.key.clone())
                        .collect();
                    (order, page_row(&page))
                };
                let mut on = focus.region().map(str::to_owned);
                for done in 0..count {
                    let near = Near {
                        order: &order,
                        regions: &regions,
                        listed: listed.as_deref(),
                    };
                    match step_item(&mut doc, near, scroller, on.as_deref(), down, row) {
                        Step::Through => {}
                        Step::To(key) => on = key,
                        Step::Stay => break,
                        // The region past the page's edge is mounted, the
                        // focus on the way to it: the step goes on from
                        // there once it is laid out.
                        Step::Mount(next) => {
                            if let Some(listed) = &listed
                                && let Some(index) = listed.index(&next)
                            {
                                let state = self.state.read().clone();
                                mount(
                                    &mut doc,
                                    scroller,
                                    listed.as_ref(),
                                    index,
                                    &mut state.borrow_mut(),
                                );
                                self.set_focus(on.map_or(Focus::Above, Focus::On));
                                return Some(Act::Item {
                                    down,
                                    count: count - done,
                                });
                            }
                            break;
                        }
                    }
                }
                stepped = Some(on.map_or(Focus::Above, Focus::On));
            }
            &Act::Column { right, count } => {
                if let Some(&(_, node)) = focus
                    .region()
                    .and_then(|key| regions.iter().find(|(kept, _)| kept == key))
                {
                    step_column(&mut doc, node, right, count);
                }
            }
            Act::Last => {
                let last = match &listed {
                    Some(listed) => listed.len().checked_sub(1).map(|index| listed.key(index)),
                    None => {
                        let page = read_page(&doc, &regions, None);
                        page.regions.last().map(|region| region.key.clone())
                    }
                };
                if let Some(key) = &last
                    && let Some(&(_, node)) = regions.iter().find(|(kept, _)| kept == key)
                {
                    reveal_item(&mut doc, scroller, node, true);
                }
                stepped = last.map(Focus::On);
            }
            Act::To(key) => {
                if let Some(&(_, node)) = regions.iter().find(|(kept, _)| kept == key) {
                    reveal_item(&mut doc, scroller, node, true);
                    stepped = Some(Focus::On(key.clone()));
                }
            }
            _ => {}
        }
        let page = read_page(&doc, &regions, listed.as_deref());
        let state = self.state.read().clone();
        let mut state = state.borrow_mut();
        if act == Act::Redraw {
            state.redraw_queued = false;
        }
        // A region the act reaches that is not in the page is mounted
        // first, and the act done again once it is laid out.
        if let Some(listed) = &listed
            && state.sought.is_none()
            && let Some(index) = reaches(&act, &focus, &state, listed.as_ref())
            && !page
                .regions
                .iter()
                .any(|region| region.key == listed.key(index))
        {
            mount(&mut doc, scroller, listed.as_ref(), index, &mut state);
            return Some(act);
        }
        let selection = state.selection.as_ref().and_then(|kept| {
            Some(Selection {
                anchor: find(&page, &kept.anchor)?,
                head: find(&page, &kept.head)?,
            })
        });
        // A search finds its own.
        let mut found = match act {
            Act::Search { .. } | Act::SearchSelection => Vec::new(),
            _ => state
                .search
                .as_ref()
                .map(|(query, _)| motion::find(&page, query))
                .unwrap_or_default(),
        };
        let extending = *self.extending.peek();
        let linewise = extending && state.linewise;
        let moved = |to: Selection| match (extending, linewise) {
            (true, true) => motion::extend_lines(
                &page,
                Selection {
                    anchor: selection.map_or(to.anchor, |selection| selection.anchor),
                    head: to.head,
                },
            ),
            (true, false) => Selection {
                anchor: selection.map_or(to.anchor, |selection| selection.anchor),
                head: to.head,
            },
            (false, _) => to,
        };
        // Where the focus goes, when the act moves it from one region to
        // another; a search on the items goes on to the region it landed
        // in.
        let mut to_focus = None;
        let mut column = None;
        let mut reveal = true;
        let mut quoted = None;
        let mut to_top = false;
        let mut scroll = None;
        // The region to keep where it was below the window's top.
        let mut keep_top = None;
        let next = match act {
            Act::Item { .. } => {
                reveal = false;
                to_top = stepped == Some(Focus::Above);
                to_focus = stepped.clone();
                // Off the region, the point a search left in it goes.
                match stepped.as_ref() == Some(&focus) {
                    true => selection,
                    false => None,
                }
            }
            Act::Column { .. } => {
                reveal = false;
                selection
            }
            Act::Top => {
                to_top = true;
                to_focus = Some(Focus::Above);
                None
            }
            Act::Last => {
                reveal = false;
                to_focus = stepped.clone();
                None
            }
            Act::Enter => {
                let Some(key) = focus.region() else {
                    return None;
                };
                to_focus = focus.stepped_in();
                // On the match a search left in it, or its first letter.
                selection
                    .filter(|selection| page.region(selection.head).key == key)
                    .or_else(|| page.region_start(key).map(Selection::point))
            }
            Act::Out => {
                reveal = false;
                state.linewise = false;
                self.extend(false);
                to_focus = focus.stepped_out();
                selection.map(|selection| Selection::point(selection.head))
            }
            Act::YankItem(register) => {
                reveal = false;
                if let Some(text) = focus
                    .region()
                    .and_then(|key| whole(&page, listed.as_deref(), key))
                    && let Some(text) =
                        self.registers
                            .peek()
                            .write(register, vec![text], true, false)
                    && let Some(clipboard) = clipboard
                {
                    let _ = clipboard.set_clipboard_text(text);
                }
                selection
            }
            Act::QuoteItem => {
                reveal = false;
                let quote = quote?;
                if let Some(text) = focus
                    .region()
                    .and_then(|key| whole(&page, listed.as_deref(), key))
                {
                    let (text, lines) = quoted_lines(&text);
                    quoted = Some((quote, Quote { text, lines }));
                }
                selection
            }
            Act::Move(motion, count) => {
                let mut next = selection;
                for _ in 0..count {
                    let (to, keep) = self.motion(&page, next, motion, state.column, linewise);
                    column = keep.or(column);
                    match to {
                        Some(to) => next = Some(moved(to)),
                        None => break,
                    }
                }
                // A count of finds selects from where the first started.
                if let (Motion::Find { .. }, Some(next), Some(from), false) =
                    (motion, next.as_mut(), selection, extending)
                {
                    next.anchor = from.head;
                }
                next
            }
            Act::To(_) => {
                reveal = false;
                to_focus = stepped.clone();
                None
            }
            Act::Extend => {
                reveal = false;
                if extending && state.linewise {
                    state.linewise = false;
                } else {
                    state.linewise = false;
                    self.extend(selection.is_some() && !extending);
                }
                selection
            }
            Act::ExtendLine => {
                reveal = false;
                if extending && state.linewise {
                    state.linewise = false;
                    self.extend(false);
                    selection
                } else {
                    let on = selection.is_some();
                    state.linewise = on;
                    self.extend(on);
                    selection.map(|selection| motion::extend_lines(&page, selection))
                }
            }
            // Acted on before the page is read.
            Act::Redraw | Act::Note | Act::Hold | Act::Tally => {
                reveal = false;
                selection
            }
            Act::Click { region, x, y } => {
                reveal = false;
                match page.hit(&region, x, y) {
                    Some(at) => {
                        to_focus = Some(Focus::In(region));
                        Some(Selection::point(at))
                    }
                    None => selection,
                }
            }
            Act::Back(left) => {
                reveal = false;
                let here = left
                    .focus
                    .region()
                    .is_none_or(|key| regions.iter().any(|(kept, _)| kept == key));
                match here {
                    true => {
                        match left
                            .held
                            .filter(|(key, _)| regions.iter().any(|(kept, _)| kept == key))
                        {
                            Some(held) => keep_top = Some(held),
                            None => scroll = Some(left.scrolled),
                        }
                        to_focus = Some(left.focus.clone());
                        left.selection.as_ref().and_then(|kept| {
                            Some(Selection {
                                anchor: find(&page, &kept.anchor)?,
                                head: find(&page, &kept.head)?,
                            })
                        })
                    }
                    false => selection,
                }
            }
            Act::Show(shown) => {
                reveal = false;
                state.hidden = !shown;
                selection
            }
            Act::Collapse => {
                state.linewise = false;
                selection.map(|selection| Selection::point(selection.head))
            }
            Act::Flip => selection.map(|selection| Selection {
                anchor: selection.head,
                head: selection.anchor,
            }),
            Act::Clear => {
                reveal = false;
                state.search = None;
                found.clear();
                selection
            }
            Act::Scroll { by, down } => {
                reveal = false;
                match &confined {
                    // Left where it is, it is either in the window or was
                    // not in it before.
                    Some(_) => {
                        let to = left.zip(window).and_then(|((y, x), window)| {
                            let line = |at: At| page.line_box((at.root, page.place(at).0));
                            match by {
                                Scroll::Half => motion::at_y(&page, y, x),
                                // A window up leaves the point on its last
                                // line, as Vim's `ctrl-b` does.
                                Scroll::Windows(_) if !down => {
                                    motion::in_window(&page, window, true, x)
                                }
                                _ => {
                                    let (top, bottom) = line(selection?.head);
                                    if top < window.0 {
                                        motion::in_window(&page, window, false, x)
                                    } else if bottom > window.1 {
                                        motion::in_window(&page, window, true, x)
                                    } else {
                                        None
                                    }
                                }
                            }
                        });
                        to.map(|to| moved(Selection::point(to))).or(selection)
                    }
                    // On the items, the focus stays on its region while any
                    // of it is in the window, and goes to the nearest that
                    // is otherwise; above them it stays, as on a draft.
                    None => {
                        if let (Some(key), Some(scroller)) = (focus.region(), scroller)
                            && let Some(nearest) =
                                nearest_in_view(&doc, &regions, scroller, key, down)
                        {
                            to_focus = Some(Focus::On(nearest));
                            None
                        } else {
                            selection
                        }
                    }
                }
            }
            Act::Align(align) => {
                reveal = false;
                if let (Some(selection), Some((top, bottom)), Some(at)) = (selection, window, was) {
                    let head = selection.head;
                    let (line_top, line_bottom) = page.line_box((head.root, page.place(head).0));
                    let by = match align {
                        Align::Top => line_top - top,
                        Align::Center => (line_top + line_bottom - top - bottom) / 2.0,
                        Align::Bottom => line_bottom - bottom,
                    };
                    scroll = Some((at + f64::from(by)).max(0.0));
                }
                selection
            }
            Act::Search { query, backward } => {
                let began = state.before_search.clone().and_then(|(_, kept)| kept);
                let from = began.as_ref().and_then(|kept| find(&page, &kept.head));
                found = motion::find(&page, &query);
                let sought = match &listed {
                    Some(listed) if !query.is_empty() => {
                        let cursor = match state.sought {
                            Some(index) => Some((index, None, true)),
                            None => {
                                let focus = state
                                    .before_search
                                    .as_ref()
                                    .map_or(&focus, |(focus, _)| focus);
                                search_cursor(listed.as_ref(), began.as_ref(), from, focus, true)
                            }
                        };
                        seek(&page, listed.as_ref(), &found, &query, cursor, backward)
                    }
                    _ => motion::next_match(&found, from, backward).map(Sought::Here),
                };
                if let (Some(Sought::Mount(index)), Some(listed)) = (&sought, &listed) {
                    mount(&mut doc, scroller, listed.as_ref(), *index, &mut state);
                    state.sought = Some(*index);
                    return Some(Act::Search { query, backward });
                }
                // Nothing matches: the focus goes back to where the search
                // began, which the window may have left.
                if sought.is_none()
                    && let (Some(listed), Some(began)) = (&listed, &began)
                    && from.is_none()
                    && let Some(index) = listed.index(&began.head.region)
                {
                    mount(&mut doc, scroller, listed.as_ref(), index, &mut state);
                    return Some(Act::Search { query, backward });
                }
                state.search = (!query.is_empty()).then_some((query, backward));
                match sought {
                    Some(Sought::Here(found)) => Some(found),
                    _ => {
                        to_focus = state.before_search.clone().map(|(focus, _)| focus);
                        began.and_then(|kept| Some(Selection::point(find(&page, &kept.head)?)))
                    }
                }
            }
            Act::Commit => {
                reveal = false;
                let began = state.before_search.take();
                let began_at = began.clone().and_then(|(_, kept)| kept);
                let from = began_at.as_ref().and_then(|kept| find(&page, &kept.head));
                if let Some((query, backward)) = state.search.clone() {
                    match &listed {
                        Some(listed) => {
                            let focus = began.as_ref().map_or(&focus, |(focus, _)| focus);
                            let began = search_cursor(
                                listed.as_ref(),
                                began_at.as_ref(),
                                from,
                                focus,
                                true,
                            )
                            .map(|(index, at, _)| (index, at));
                            let landing =
                                landing(&page, listed.as_ref(), &found, selection, began, backward);
                            self.say_count(&mut state, listed.as_ref(), &query, landing);
                        }
                        None => self.frame.echo(search_said(
                            &query,
                            landed(&found, selection, from, backward),
                        )),
                    }
                }
                selection
            }
            Act::Restore { kept } => {
                if !kept {
                    state.search = None;
                    found.clear();
                }
                let began = state.before_search.take();
                if let Some((focus, _)) = &began {
                    to_focus = Some(focus.clone());
                }
                began
                    .and_then(|(_, kept)| kept)
                    .and_then(|kept| Some(Selection::point(find(&page, &kept.head)?)))
            }
            Act::Next { backward, count } => {
                let Some((query, forward_was_back)) = state.search.clone() else {
                    return None;
                };
                let back = backward != forward_was_back;
                let mut next = selection;
                let began = match &listed {
                    Some(listed) => match state.sought {
                        Some(index) => Some((index, None, true)),
                        None => {
                            let at = selection.map(|selection| selection.start());
                            search_cursor(
                                listed.as_ref(),
                                state.selection.as_ref(),
                                at,
                                &focus,
                                false,
                            )
                        }
                    },
                    None => None,
                };
                match &listed {
                    Some(listed) => {
                        let mut cursor = began;
                        for done in 0..count {
                            match seek(&page, listed.as_ref(), &found, &query, cursor, back) {
                                Some(Sought::Here(found)) => {
                                    next = Some(found);
                                    cursor = listed
                                        .index(&page.region(found.anchor).key)
                                        .map(|index| (index, Some(found.anchor), false));
                                }
                                Some(Sought::Mount(index)) => {
                                    mount(&mut doc, scroller, listed.as_ref(), index, &mut state);
                                    state.sought = Some(index);
                                    return Some(Act::Next {
                                        backward,
                                        count: count - done,
                                    });
                                }
                                None => break,
                            }
                        }
                    }
                    None => {
                        for _ in 0..count {
                            next =
                                motion::next_match(&found, next.map(|s| s.start()), back).or(next);
                        }
                    }
                }
                let from = selection.map(|selection| selection.start());
                match &listed {
                    Some(listed) => {
                        let began = began.map(|(index, at, _)| (index, at.or(from)));
                        let landing = landing(&page, listed.as_ref(), &found, next, began, back);
                        self.say_count(&mut state, listed.as_ref(), &query, landing);
                    }
                    None => self
                        .frame
                        .echo(search_said(&query, landed(&found, next, from, back))),
                }
                next
            }
            Act::SearchSelection => {
                let selection = selection?;
                let query = page.text(selection.start(), selection.end());
                found = motion::find(&page, &query);
                state.search = Some((query, false));
                Some(selection)
            }
            Act::Yank(register) => {
                if let Some(selection) = selection
                    && let Some(text) = self.registers.peek().write(
                        register,
                        vec![page.text(selection.start(), selection.end())],
                        true,
                        false,
                    )
                    && let Some(clipboard) = clipboard
                {
                    let _ = clipboard.set_clipboard_text(text);
                }
                selection
            }
            Act::Quote => {
                let quote = quote?;
                match selection.and_then(|selection| motion::quote(&page, selection)) {
                    Some((text, lines)) => {
                        quoted = Some((quote, Quote { text, lines }));
                        None
                    }
                    None => {
                        self.frame.echo("select lines in one message to quote");
                        selection
                    }
                }
            }
        };
        // A search on the items lands on the region its match is in;
        // inside one it stays there.
        let to_focus = to_focus.or_else(|| match (&focus, next) {
            (Focus::In(_), _) => None,
            (_, Some(next)) => Some(Focus::On(page.region(next.head).key.clone())),
            (_, None) => None,
        });
        let now = to_focus.unwrap_or_else(|| focus.clone());
        // The point is drawn only inside a region; on the items, only a
        // match a search lit shows where it is.
        let inside = now.inside();
        state.column = column;
        state.selection = next.map(|now| Kept {
            anchor: spot(&page, now.anchor),
            head: spot(&page, now.head),
        });
        if next.is_none() || !inside {
            state.linewise = false;
            self.extend(false);
        }
        let shown = next.filter(|_| !state.hidden && inside);
        let sets = state.sets.clone();
        drop(state);
        self.set_focus(now);
        // The window and a window's height above and below it.
        let window = scroller
            .and_then(|scroller| doc.get_client_bounding_rect(scroller))
            .map(|view| (view.y - view.height, view.y + 2.0 * view.height));
        let lights = lights(&doc, &page, shown, &found, window);
        let head_line = next.map(|selection| {
            let head = selection.head;
            page.line_box((head.root, page.place(head).0))
        });
        let head_across = next.map(|selection| {
            let head = selection.head;
            let root = page.root(head);
            let line = &root.line(page.place(head).0);
            (root.node, (line.left, line.left + root.width()))
        });
        // The page is borrowed from the document until here.
        paint(&mut doc, &sets, lights);
        if let (Some(scroller), Some(top)) = (scroller, scroll) {
            doc.scroll_to(scroller, 0.0, top, ScrollBehavior::Instant);
        }
        if let (Some(scroller), Some((key, below))) = (scroller, keep_top) {
            hold(&mut doc, &regions, scroller, &key, below);
        }
        if let Some(scroller) = scroller
            && (reveal || to_top)
        {
            if let Some((node, across)) = head_across.filter(|_| !to_top) {
                reveal_across(&mut doc, node, scroller, across);
            }
            match head_line.filter(|_| !to_top) {
                Some(line) => reveal_line(&mut doc, scroller, line),
                // Left above the regions: to the top, where they start.
                None if to_top => doc.scroll_to(scroller, 0.0, 0.0, ScrollBehavior::Instant),
                None => {}
            }
        }
        // Programmatic scrolls are kept too, should the page not say so.
        let scrolled = offset(&doc);
        // Moved, what it leaves at the top is what a hold keeps there,
        // even before the scroller says so. Not moved, a hold still keeps
        // what was there before regions grew.
        let held = (scrolled != was)
            .then(|| scroller.and_then(|scroller| top_region(&doc, &regions, scroller)));
        drop(doc);
        if let Some(held) = held {
            self.state.read().borrow_mut().held = held;
        }
        if let Some(scrolled) = scrolled {
            self.state.read().borrow_mut().scrolled = scrolled;
            self.note_top(scrolled);
        }
        if let Some((quote, text)) = quoted {
            quote.call(text);
        }
        None
    }

    fn set_focus(&self, focus: Focus) {
        if *self.focus.peek() != focus {
            let mut signal = self.focus;
            signal.set(focus);
        }
    }

    /// Where `motion` takes the selection, and the column `j` and `k`
    /// keep, if it is one of theirs.
    fn motion(
        &self,
        page: &Page,
        selection: Option<Selection>,
        motion: Motion,
        column: Option<f32>,
        linewise: bool,
    ) -> (Option<Selection>, Option<f32>) {
        let last_line = || {
            let root = page.roots.len().checked_sub(1)?;
            Some(page.at_x((root, page.roots[root].line_count() - 1), 0.0))
        };
        // The page is the region stepped into: a point lost from it, its
        // words drawn again, starts again at its first letter.
        let Some(selection) = selection.or_else(|| page.first().map(Selection::point)) else {
            return (None, None);
        };
        let head = selection.head;
        let point = |at: Option<At>| at.map(Selection::point);
        match motion {
            Motion::Left => (point(page.previous(head)), None),
            Motion::Right => (point(page.next(head)), None),
            Motion::Down | Motion::Up if linewise => (
                point(motion::step_text_line(page, head, motion == Motion::Down)),
                None,
            ),
            Motion::Down | Motion::Up => {
                let x = column.unwrap_or_else(|| page.letter(head).x);
                let by = if motion == Motion::Down { 1 } else { -1 };
                (point(motion::vertical(page, head, by, x)), Some(x))
            }
            Motion::WordStart { big } => (motion::next_word_start(page, head, big), None),
            Motion::WordEnd { big } => (motion::next_word_end(page, head, big), None),
            Motion::WordBack { big } => (motion::previous_word_start(page, head, big), None),
            Motion::Line => (Some(motion::select_line(page, selection)), None),
            Motion::LineStart => (point(Some(motion::text_line(page, head).0)), None),
            Motion::LineEnd => (point(Some(motion::line_end(page, head))), None),
            Motion::FirstLetter => (point(Some(motion::first_letter(page, head))), None),
            Motion::All => match (page.first(), page.last()) {
                (Some(anchor), Some(head)) => (Some(Selection { anchor, head }), None),
                _ => (None, None),
            },
            Motion::FirstLine => (point(page.first()), None),
            Motion::LastLine => (point(last_line()), None),
            Motion::Find { find, target } => (motion::find_letter(page, head, find, target), None),
            Motion::Object { object, around } => (motion::object(page, head, object, around), None),
            Motion::Paragraph { forward: true } => {
                (point(Some(motion::next_paragraph(page, head))), None)
            }
            Motion::Paragraph { forward: false } => {
                (point(Some(motion::previous_paragraph(page, head))), None)
            }
            Motion::Bracket => (point(motion::matching_bracket(page, head)), None),
        }
    }

    /// Scrolls the window `by`, down or up. Returns where the point was
    /// in the window, as the top of its line and its letter's place in
    /// the line, so it can be kept in the window; nothing if it was not
    /// in it.
    #[allow(clippy::too_many_arguments)]
    fn scroll(
        &self,
        doc: &mut BaseDocument,
        regions: &[(String, NodeId)],
        listed: Option<&dyn Listed>,
        scroller: Option<NodeId>,
        by: Scroll,
        down: bool,
    ) -> Option<(f32, f32)> {
        let scroller = scroller?;
        let view = doc.get_client_bounding_rect(scroller)?;
        let offset = doc.get_node(scroller)?.scroll_offset().y;
        let head = self
            .state
            .read()
            .borrow()
            .selection
            .clone()
            .map(|kept| kept.head);
        let page = read_page(doc, regions, listed);
        let was = head.and_then(|head| {
            let head = find(&page, &head)?;
            let (top, bottom) = page.line_box((head.root, page.place(head).0));
            let (top_edge, foot) = (view.y as f32, (view.y + view.height) as f32);
            (top >= top_edge - EDGE && bottom <= foot + EDGE).then(|| (top, page.letter(head).x))
        });
        // By whole lines, as rho-gui's editor scrolled: lines that started
        // on the window's top edge still do.
        let row = page
            .roots
            .first()
            .map(|root| root.line(0))
            .map(|line| line.bottom - line.top)
            .map_or(1.0, |row| f64::from(row).max(1.0));
        drop(page);
        let rows = (view.height / row).floor();
        let rows = match by {
            Scroll::Half => (rows / 2.0).floor().max(1.0),
            Scroll::Windows(count) => (rows - 1.0).max(1.0) * count as f64,
            Scroll::Lines(count) => count as f64,
        };
        let by = rows * row * if down { 1.0 } else { -1.0 };
        doc.scroll_to(
            scroller,
            0.0,
            (offset + by).max(0.0),
            ScrollBehavior::Instant,
        );
        was
    }
}

/// The page, in the order `listed` gives its regions when there is one.
fn read_page<'a>(
    doc: &'a BaseDocument,
    regions: &[(String, NodeId)],
    listed: Option<&dyn Listed>,
) -> Page<'a> {
    match listed {
        Some(listed) => Page::read_in(doc, regions, |key| listed.index(key)),
        None => Page::read(doc, regions),
    }
}

/// Mounts the region at `index`, scrolls to where it is thought to be,
/// and holds the next act until it is laid out.
fn mount(
    doc: &mut BaseDocument,
    scroller: Option<NodeId>,
    listed: &dyn Listed,
    index: usize,
    state: &mut State,
) {
    if let (Some(top), Some(scroller)) = (listed.mount(index), scroller) {
        doc.scroll_to(scroller, 0.0, top, ScrollBehavior::Instant);
    }
    state.awaited = Some(listed.key(index));
}

/// The region of all [`Listed`] ones `act` reaches, which must be in the
/// page for it to act; `None` for an act that goes on from wherever the
/// focus is, or follows the page. `j` and `k` mount the region they step
/// to themselves, as they step.
fn reaches(act: &Act, focus: &Focus, state: &State, listed: &dyn Listed) -> Option<usize> {
    match act {
        Act::Last => listed.len().checked_sub(1),
        Act::To(key) | Act::Click { region: key, .. } => listed.index(key),
        Act::Back(left) => listed.index(left.focus.region()?),
        Act::Restore { .. } => listed.index(state.before_search.as_ref()?.0.region()?),
        Act::Enter | Act::YankItem(_) | Act::QuoteItem | Act::Column { .. } => {
            listed.index(focus.region()?)
        }
        _ => None,
    }
}

/// Where a search goes on from among every [`Listed`] region (see
/// [`seek`]): the point's region and letter at `at`, or the region the
/// focus is on, its own matches counting when `inclusive`; from the start
/// above the regions.
fn search_cursor(
    listed: &dyn Listed,
    kept: Option<&Kept>,
    at: Option<At>,
    focus: &Focus,
    inclusive: bool,
) -> Option<(usize, Option<At>, bool)> {
    match kept.and_then(|kept| listed.index(&kept.head.region)) {
        Some(index) => Some((index, at, false)),
        None => Some((listed.index(focus.region()?)?, None, inclusive)),
    }
}

/// The regions as the items `j` and `k` step through: those in the page in
/// reading order, and every one when a list holds them.
#[derive(Clone, Copy)]
struct Near<'a> {
    order: &'a [String],
    regions: &'a [(String, NodeId)],
    listed: Option<&'a dyn Listed>,
}

impl Near<'_> {
    /// The region after `key` (before it, `!down`); the first when `key`
    /// is `None`, above them.
    fn next(&self, key: Option<&str>, down: bool) -> Option<String> {
        match self.listed {
            Some(listed) => {
                let index = match key {
                    None if down => 0,
                    None => return None,
                    Some(key) => {
                        let index = listed.index(key)?;
                        match down {
                            true => index + 1,
                            false => index.checked_sub(1)?,
                        }
                    }
                };
                (index < listed.len()).then(|| listed.key(index))
            }
            None => {
                let index = match key {
                    None if down => 0,
                    None => return None,
                    Some(key) => {
                        let index = self.order.iter().position(|kept| kept == key)?;
                        match down {
                            true => index + 1,
                            false => index.checked_sub(1)?,
                        }
                    }
                };
                self.order.get(index).cloned()
            }
        }
    }

    fn node(&self, key: &str) -> Option<NodeId> {
        self.regions
            .iter()
            .find(|(kept, _)| kept == key)
            .map(|&(_, node)| node)
    }
}

/// What a step of `j` or `k` did.
#[derive(Debug, PartialEq)]
enum Step {
    /// Scrolled on through the region the focus is on, taller than the
    /// window.
    Through,
    /// To the region of this key, or above them all.
    To(Option<String>),
    /// Nowhere further: the last region, or above them.
    Stay,
    /// To the region of this key, which is not in the page.
    Mount(String),
}

/// One step of `j` (`down`) or `k` from the region `on`, or from above
/// them: a region going on past the window's foot (`j`) or top (`k`) is
/// scrolled through, a window less a `row` at a time, before the focus
/// leaves it; the region stepped to is brought into view.
fn step_item(
    doc: &mut BaseDocument,
    near: Near<'_>,
    scroller: Option<NodeId>,
    on: Option<&str>,
    down: bool,
    row: f64,
) -> Step {
    let view =
        scroller.and_then(|scroller| Some((scroller, doc.get_client_bounding_rect(scroller)?)));
    if let (Some(key), Some((scroller, view))) = (on, view)
        && let Some(node) = near.node(key)
        && let Some(rect) = doc.get_client_bounding_rect(node)
    {
        let step = (view.height - row).max(row);
        // How far it goes on past the edge it is read towards.
        let past = match down {
            true => rect.y + rect.height - (view.y + view.height),
            false => view.y - rect.y,
        };
        if past > f64::from(EDGE)
            && let Some(at) = doc.get_node(scroller).map(|node| node.scroll_offset().y)
        {
            let by = past.min(step) * if down { 1.0 } else { -1.0 };
            doc.scroll_to(scroller, 0.0, (at + by).max(0.0), ScrollBehavior::Instant);
            let now = doc
                .get_node(scroller)
                .map_or(at, |node| node.scroll_offset().y);
            if now != at {
                return Step::Through;
            }
        }
    }
    let Some(next) = near.next(on, down) else {
        return match (on, down) {
            // `k` from the first region: above them.
            (Some(_), false) => Step::To(None),
            _ => Step::Stay,
        };
    };
    match near.node(&next) {
        Some(node) => {
            if let Some((scroller, _)) = view {
                reveal_item(doc, Some(scroller), node, down);
            }
            Step::To(Some(next))
        }
        None => Step::Mount(next),
    }
}

/// Scrolls `scroller` as little as shows all of the region `node`; one
/// taller than the window shows its top when stepped onto going down, its
/// foot going up.
fn reveal_item(doc: &mut BaseDocument, scroller: Option<NodeId>, node: NodeId, down: bool) {
    let Some(scroller) = scroller else {
        return;
    };
    let (Some(view), Some(rect), Some(at)) = (
        doc.get_client_bounding_rect(scroller),
        doc.get_client_bounding_rect(node),
        doc.get_node(scroller).map(|node| node.scroll_offset().y),
    ) else {
        return;
    };
    let (top, foot) = (
        rect.y - view.y,
        rect.y + rect.height - (view.y + view.height),
    );
    let by = if rect.height > view.height {
        if down { top } else { foot }
    } else if top < 0.0 {
        top
    } else if foot > 0.0 {
        foot
    } else {
        return;
    };
    doc.scroll_to(scroller, 0.0, (at + by).max(0.0), ScrollBehavior::Instant);
}

/// The region nearest `key` that shows in the window, when `key`'s does
/// not: the first below the window's top scrolling down, the last above
/// its foot scrolling up. `None` while `key`'s shows, or is not in the
/// page.
fn nearest_in_view(
    doc: &BaseDocument,
    regions: &[(String, NodeId)],
    scroller: NodeId,
    key: &str,
    down: bool,
) -> Option<String> {
    let view = doc.get_client_bounding_rect(scroller)?;
    let shows = |node: NodeId| {
        doc.get_client_bounding_rect(node).is_some_and(|rect| {
            rect.height > 0.0 && rect.y + rect.height > view.y && rect.y < view.y + view.height
        })
    };
    let &(_, node) = regions.iter().find(|(kept, _)| kept == key)?;
    if shows(node) {
        return None;
    }
    let mut showing: Vec<(f64, &String)> = regions
        .iter()
        .filter(|(_, node)| shows(*node))
        .filter_map(|(key, node)| Some((doc.get_client_bounding_rect(*node)?.y, key)))
        .collect();
    showing.sort_by(|a, b| a.0.total_cmp(&b.0));
    let nearest = match down {
        true => showing.first(),
        false => showing.last(),
    };
    nearest.map(|(_, key)| (*key).clone())
}

/// How tall a line of the page is, to scroll by whole lines.
fn page_row(page: &Page) -> f64 {
    page.roots
        .first()
        .map(|root| root.line(0))
        .map(|line| line.bottom - line.top)
        .map_or(1.0, |row| f64::from(row).max(1.0))
}

/// Where the columns of `strip`'s multicol layout start, in scroll-content
/// pixels: `0`, one column pitch, two pitches, and so on. Reading the
/// multicol layout directly rather than the lines' left edges keeps lists,
/// quotes, code blocks and tables from adding false stops between columns.
fn column_edges(doc: &BaseDocument, strip: NodeId) -> Vec<f64> {
    let mut stack = vec![strip];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if let Some(columns) = node
            .element_data()
            .and_then(|element| element.multicol.as_deref())
            && columns.column_count > 1
        {
            return (0..columns.column_count)
                .map(|column| f64::from(columns.column_x(column)))
                .collect();
        }
        stack.extend(node.children.iter().rev().copied());
    }
    Vec::new()
}

/// Scrolls the strip of columns in the region `node` sideways `count`
/// columns (`right`, or back), resting on each column's left edge; at
/// either end it stays.
fn step_column(doc: &mut BaseDocument, node: NodeId, right: bool, count: usize) {
    let Some(strip) = strip_in(doc, node) else {
        return;
    };
    let edges = column_edges(doc, strip);
    if edges.is_empty() {
        return;
    }
    for _ in 0..count {
        let Some(scrolled) = doc.get_node(strip).map(|node| *node.scroll_offset()) else {
            return;
        };
        let to = match right {
            true => edges
                .iter()
                .copied()
                .find(|&edge| edge > scrolled.x + f64::from(EDGE)),
            false => edges
                .iter()
                .copied()
                .rev()
                .find(|&edge| edge < scrolled.x - f64::from(EDGE)),
        };
        let Some(to) = to else {
            break;
        };
        doc.scroll_to(strip, to, scrolled.y, ScrollBehavior::Instant);
    }
}

/// The strip of columns in the region `node`: the element in it that
/// scrolls sideways, as a long message's words do.
fn strip_in(doc: &BaseDocument, node: NodeId) -> Option<NodeId> {
    let mut stack = vec![node];
    while let Some(id) = stack.pop() {
        let node = doc.get_node(id)?;
        if node.is_scroll_container() && node.scroll_width() > node.client_width() {
            return Some(id);
        }
        stack.extend(node.children.iter().rev().copied());
    }
    None
}

/// All the words of the region `key`: as its list holds them, its Markdown,
/// or as the page lays them out.
fn whole(page: &Page, listed: Option<&dyn Listed>, key: &str) -> Option<String> {
    if let Some(listed) = listed {
        return Some(listed.text(listed.index(key)?));
    }
    let region = page.regions.iter().find(|region| region.key == key)?;
    if region.roots.is_empty() {
        return None;
    }
    let first = page.root_start(region.roots.start);
    let last = page.root_end(region.roots.end - 1);
    Some(page.text(first, last))
}

/// `text`'s lines, each with `> ` in front, and how many.
fn quoted_lines(text: &str) -> (String, usize) {
    let lines: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    let mut quoted = String::new();
    for line in &lines {
        quoted.push_str("> ");
        quoted.push_str(line);
        quoted.push('\n');
    }
    (quoted, lines.len())
}

/// Where a search goes next among every [`Listed`] region.
enum Sought {
    /// A match on the page.
    Here(Selection),
    /// The region at this index has a match in its model text: mounted, the
    /// search goes on there.
    Mount(usize),
}

/// The match after `cursor` (or before it, `backward`) in the list's order,
/// around the end: on the page where the regions are mounted, in the model
/// text where they are not. `cursor` is a region's index, the letter in it
/// the search goes on from when it is on the page, and whether the
/// region's own matches count when it has none. `None` matches nothing.
fn seek(
    page: &Page,
    listed: &dyn Listed,
    found: &[Selection],
    query: &str,
    cursor: Option<(usize, Option<At>, bool)>,
    backward: bool,
) -> Option<Sought> {
    let len = listed.len();
    if len == 0 {
        return None;
    }
    let (start, at, inclusive) = cursor.unwrap_or((if backward { len - 1 } else { 0 }, None, true));
    let start = start.min(len - 1);
    // The page is read in the list's order.
    let placed: Vec<usize> = page
        .regions
        .iter()
        .filter_map(|region| listed.index(&region.key))
        .collect();
    let exact = query.chars().any(char::is_uppercase);
    for step in 0..=len {
        let index = match backward {
            false => (start + step) % len,
            true => (start + len - step % len) % len,
        };
        let around = step == len;
        match placed.binary_search(&index) {
            Ok(region) => {
                let mut here = found.iter().filter(|found| {
                    page.root(found.anchor).region == region
                        && match (at, step, around) {
                            (Some(at), 0, _) => match backward {
                                false => found.anchor > at,
                                true => found.anchor < at,
                            },
                            (Some(at), _, true) => match backward {
                                false => found.anchor <= at,
                                true => found.anchor >= at,
                            },
                            (None, 0, _) => inclusive,
                            (None, _, true) => false,
                            _ => true,
                        }
                });
                let found = match backward {
                    false => here.next(),
                    true => here.next_back(),
                };
                if let Some(found) = found {
                    return Some(Sought::Here(*found));
                }
            }
            Err(_) if (step == 0 && !inclusive) || around => {}
            Err(_) => {
                if motion::contains(&listed.text(index), query, exact) {
                    return Some(Sought::Mount(index));
                }
            }
        }
    }
    None
}

/// Where `spot` is on `page` now, its offset held to the root's text.
fn find(page: &Page, spot: &Spot) -> Option<At> {
    let region = page
        .regions
        .iter()
        .find(|region| region.key == spot.region)?;
    if region.roots.is_empty() {
        return None;
    }
    let root = (region.roots.start + spot.root).min(region.roots.end - 1);
    let text = &page.roots[root];
    let offset = spot.offset.min(text.text.len());
    let (line, letter) = text.place(offset);
    Some(At {
        root,
        offset: text.line(line).letters[letter].range.start,
    })
}

fn spot(page: &Page, at: At) -> Spot {
    let region = page.region(at);
    Spot {
        region: region.key.clone(),
        root: at.root - region.roots.start,
        offset: at.offset,
    }
}

/// What [`paint`] lights: the matches, and the selection with the point.
struct Lights {
    found: Vec<TextHighlight>,
    selected: Vec<TextHighlight>,
}

/// Lights `found`, the selection and the point on it.
fn lights(
    doc: &BaseDocument,
    page: &Page,
    selection: Option<Selection>,
    found: &[Selection],
    window: Option<(f64, f64)>,
) -> Lights {
    let background = oklch(MATCH);
    // Only the matches in roots near the window, from `window`'s top to
    // its bottom: lighting a match lays out its root, and a page may hold
    // thousands. A scroll lights what it brings in ([`Reader::scrolled`]).
    let near = |root: usize| {
        window.is_none_or(|(top, bottom)| {
            doc.get_client_bounding_rect(page.roots[root].node)
                .is_some_and(|rect| rect.y < bottom && rect.y + rect.height > top)
        })
    };
    let mut asked: Option<(usize, bool)> = None;
    let mut in_view = |found: &&Selection| {
        let root = found.anchor.root;
        match asked {
            Some((asked, near)) if asked == root => near,
            _ => {
                let is_near = near(root);
                asked = Some((root, is_near));
                is_near
            }
        }
    };
    let lit = |selection: &Selection| {
        page.ranges(selection.start(), selection.end())
            .into_iter()
            .map(|(root, range)| TextHighlight {
                node: page.roots[root].node,
                range,
                background,
                color: None,
            })
            .collect::<Vec<_>>()
    };
    let found = found.iter().filter(&mut in_view).flat_map(lit).collect();
    let mut selected = Vec::new();
    if let Some(selection) = selection {
        if selection.anchor != selection.head {
            selected = lit(&selection);
        }
        let head = selection.head;
        let node = page.roots[head.root].node;
        selected.push(TextHighlight {
            node,
            range: page.letter(head).range.clone(),
            background: letter_colour(doc, node, head.offset).unwrap_or(oklch(POINT)),
            color: Some(oklch(POINT_TEXT)),
        });
    }
    Lights { found, selected }
}

/// The colour the letter at byte `offset` of the inline root `root` is
/// drawn in.
fn letter_colour(doc: &BaseDocument, root: NodeId, offset: usize) -> Option<Color> {
    let layout = &doc
        .get_node(root)?
        .element_data()?
        .inline_layout_data
        .as_ref()?
        .layout;
    let cluster = parley::Cluster::from_byte_index(layout, offset)?;
    let styles = doc.get_node(cluster.style().brush.id)?.primary_styles()?;
    Some(styles.clone_color().as_color_color())
}

fn paint(doc: &mut BaseDocument, sets: &Sets, lights: Lights) {
    doc.set_text_highlights(&sets.found, lights.found);
    doc.set_text_highlights(&sets.selected, lights.selected);
}

/// Scrolls `scroller` the least that shows the line from `top` to
/// `bottom` (viewport pixels), as `scrollIntoView({block: "nearest"})`.
/// Whether `node` and every element it is in are displayed.
fn displayed(doc: &BaseDocument, node: &Node) -> bool {
    let mut at = Some(node);
    while let Some(node) = at {
        if node
            .primary_styles()
            .is_some_and(|styles| styles.get_box().display.is_none())
        {
            return false;
        }
        at = node.parent.and_then(|parent| doc.get_node(parent));
    }
    true
}

/// Which match of how many a search landed on, from the first, and
/// whether it went round the end to get there.
#[derive(Debug, PartialEq)]
struct Landed {
    at: usize,
    of: usize,
    round: bool,
}

/// Where `on` is among the page's matches, `found`, gone to from `from`.
fn landed(
    found: &[Selection],
    on: Option<Selection>,
    from: Option<At>,
    backward: bool,
) -> Option<Landed> {
    let on = on?;
    let at = found.iter().position(|found| found.anchor == on.anchor)?;
    let anchor = found[at].anchor;
    Some(Landed {
        at,
        of: found.len(),
        round: from.is_some_and(|from| match backward {
            false => anchor <= from,
            true => anchor >= from,
        }),
    })
}

/// Where a search landed among a list's regions, before they are
/// counted: its region, and the page's matches in it, before the one it
/// is on and in all.
#[derive(Clone, Debug, PartialEq)]
struct Landing {
    region: String,
    within: usize,
    here: usize,
    /// It went round the end to get there.
    round: bool,
}

/// Where `on` is among the page's matches of a list, gone to from
/// `began`, a region's index and where in it when it is on the page.
fn landing(
    page: &Page,
    listed: &dyn Listed,
    found: &[Selection],
    on: Option<Selection>,
    began: Option<(usize, Option<At>)>,
    backward: bool,
) -> Option<Landing> {
    let on = on?;
    if !found.iter().any(|found| found.anchor == on.anchor) {
        return None;
    }
    let placed = page.root(on.anchor).region;
    let key = &page.regions[placed].key;
    let region = listed.index(key)?;
    let in_region = || {
        found
            .iter()
            .filter(|found| page.root(found.anchor).region == placed)
    };
    Some(Landing {
        region: key.clone(),
        within: in_region().filter(|found| found.anchor < on.anchor).count(),
        here: in_region().count(),
        round: began.is_some_and(|(from, at)| match backward {
            false => region < from || (region == from && at.is_some_and(|at| on.anchor <= at)),
            true => region > from || (region == from && at.is_some_and(|at| on.anchor >= at)),
        }),
    })
}

impl Landing {
    /// Which match of how many it is among every region's: the others'
    /// `counts`, off their model text, which the page may not hold, and
    /// its own region's on the page.
    fn landed(&self, listed: &dyn Listed, counts: &[usize]) -> Option<Landed> {
        let region = listed.index(&self.region)?;
        let before: usize = counts.get(..region)?.iter().sum();
        let after: usize = counts.get(region + 1..)?.iter().sum();
        Some(Landed {
            at: before + self.within,
            of: before + self.here + after,
            round: self.round,
        })
    }
}

/// How long a frame counts a search's matches for.
const COUNT_FOR: std::time::Duration = std::time::Duration::from_micros(200);

/// A search's matches in each region of a list, by the stamp of the
/// region's words, counted off its model text: a region is counted again
/// only when its stamp changes, so `n` counts what changed, not every
/// region.
#[derive(Default)]
struct Tally {
    query: String,
    exact: bool,
    /// Each stamp's count, and the last whole count that met it.
    counts: HashMap<u64, (usize, u64), BuildHasherDefault<StampHasher>>,
    /// How many whole counts there were.
    round: u64,
    /// A landing whose count was left for later frames.
    landing: Option<Landing>,
}

impl Tally {
    /// Each region's count of `query`, counting those not counted yet
    /// until `until`; `None` when time ran out first, the regions counted
    /// kept for the next time.
    fn counts(
        &mut self,
        listed: &dyn Listed,
        query: &str,
        until: std::time::Instant,
    ) -> Option<Vec<usize>> {
        let exact = query.chars().any(char::is_uppercase);
        if self.query != query || self.exact != exact {
            *self = Tally {
                query: query.to_owned(),
                exact,
                ..Tally::default()
            };
        }
        let round = self.round + 1;
        let mut counts = Vec::with_capacity(listed.len());
        let mut whole = true;
        for index in 0..listed.len() {
            let stamp = listed.stamp(index);
            match self.counts.get_mut(&stamp) {
                Some((count, met)) => {
                    *met = round;
                    counts.push(*count);
                }
                None if whole && std::time::Instant::now() < until => {
                    let count = motion::count(&listed.text(index), query, exact);
                    self.counts.insert(stamp, (count, round));
                    counts.push(count);
                }
                None => whole = false,
            }
        }
        if !whole {
            return None;
        }
        // Words no region has now.
        self.counts.retain(|_, (_, met)| *met == round);
        self.round = round;
        Some(counts)
    }
}

/// Hashes a stamp as itself: a stamp is a hash already, and `n` looks
/// up every region's.
#[derive(Default)]
struct StampHasher(u64);

impl Hasher for StampHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("only stamps are hashed")
    }

    fn write_u64(&mut self, stamp: u64) {
        self.0 = stamp;
    }
}

/// What a search says as it lands, as every surface says it
/// ([`search::said`]): which match of how many it is on, and whether it
/// went round the end to get there.
fn search_said(query: &str, landed: Option<Landed>) -> String {
    search::said(
        query,
        landed.map(|landed| search::Found {
            at: landed.at,
            of: landed.of,
            wrapped: landed.round,
        }),
    )
}

/// The region at the top of `scroller`'s window, and how far below the
/// window's top it starts: the first that reaches into the window.
fn top_region(
    doc: &BaseDocument,
    regions: &[(String, NodeId)],
    scroller: NodeId,
) -> Option<(String, f64)> {
    let view = doc.get_client_bounding_rect(scroller)?;
    regions
        .iter()
        .filter_map(|(key, node)| {
            let rect = doc.get_client_bounding_rect(*node)?;
            (rect.height > 0.0 && rect.y + rect.height > view.y).then_some((key, rect.y - view.y))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(key, below)| (key.clone(), below))
}

/// Scrolls `scroller` so the region `key` starts `below` the window's top
/// again.
/// [`hold`], unless the window is at the top: there a hold keeps
/// nothing, so mail landing above the window is in view at once and moves
/// the rest down (`chat.new messages land below the draft`), even when
/// the region it kept was taken before the window went to the top.
fn hold_scrolled(
    doc: &mut BaseDocument,
    regions: &[(String, NodeId)],
    scroller: NodeId,
    key: &str,
    below: f64,
) {
    let at_top = doc
        .get_node(scroller)
        .is_none_or(|node| node.scroll_offset().y <= 0.0);
    if !at_top {
        hold(doc, regions, scroller, key, below);
    }
}

fn hold(
    doc: &mut BaseDocument,
    regions: &[(String, NodeId)],
    scroller: NodeId,
    key: &str,
    below: f64,
) {
    let Some(node) = regions
        .iter()
        .find(|(kept, _)| kept == key)
        .map(|(_, node)| *node)
    else {
        return;
    };
    let (Some(view), Some(rect), Some(at)) = (
        doc.get_client_bounding_rect(scroller),
        doc.get_client_bounding_rect(node),
        doc.get_node(scroller).map(|node| node.scroll_offset().y),
    ) else {
        return;
    };
    let by = rect.y - view.y - below;
    if by != 0.0 {
        doc.scroll_to(scroller, 0.0, (at + by).max(0.0), ScrollBehavior::Instant);
    }
}

fn reveal_line(doc: &mut BaseDocument, scroller: NodeId, (top, bottom): (f32, f32)) {
    let (Some(view), Some(node)) = (
        doc.get_client_bounding_rect(scroller),
        doc.get_node(scroller),
    ) else {
        return;
    };
    let offset = node.scroll_offset().y;
    let (top, bottom) = (top as f64, bottom as f64);
    let to = if top < view.y {
        offset + top - view.y
    } else if bottom > view.y + view.height {
        // Down by whole lines, as an editor scrolls: the window's top
        // stays on a line's top, and the part line is at its foot.
        let row = bottom - top;
        let lines = ((bottom - (view.y + view.height)) / row).ceil();
        (offset + lines * row).min(offset + top - view.y)
    } else {
        return;
    };
    doc.scroll_to(scroller, 0.0, to, ScrollBehavior::Instant);
}

/// Scrolls each scroller between `node` and the regions' `scroller`
/// sideways, as little as shows `(left, right)`, in viewport pixels, when
/// any of it is out of view: a strip as wide as two columns follows the
/// point a column at a time, its column coming in at the edge it was past,
/// and so always rests on columns' edges, never on part of one.
fn reveal_across(
    doc: &mut BaseDocument,
    node: NodeId,
    scroller: NodeId,
    (left, right): (f32, f32),
) {
    let (mut left, mut right) = (f64::from(left), f64::from(right));
    let mut current = doc.get_node(node).and_then(|node| node.parent);
    while let Some(id) = current.filter(|&id| id != scroller) {
        let Some(node) = doc.get_node(id) else {
            return;
        };
        current = node.parent;
        if !node.is_scroll_container() || node.scroll_width() <= node.client_width() {
            continue;
        }
        let (offset, down) = (node.scroll_offset().x, node.scroll_offset().y);
        let Some(view) = doc.get_client_bounding_rect(id) else {
            continue;
        };
        if left >= view.x && right <= view.x + view.width {
            continue;
        }
        // Past the right edge, its right edge to the view's; past the left,
        // or wider than the view, its left edge to the view's.
        let to = match left < view.x || right - left > view.width {
            true => offset + left - view.x,
            false => offset + right - (view.x + view.width),
        };
        doc.scroll_to(id, to, down, ScrollBehavior::Instant);
        // What it showed moved by as much as it scrolled.
        let moved = doc.get_node(id).map_or(0.0, |node| node.scroll_offset().x) - offset;
        left -= moved;
        right -= moved;
    }
}

fn oklch([l, c, h]: [f32; 3]) -> Color {
    peniko::color::AlphaColor::<peniko::color::Oklch>::new([l, c, h, 1.0]).convert()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use blitz_dom::Document as _;
    use blitz_traits::shell::{ColorScheme, Viewport};
    use dioxus_native::prelude::keyboard_types::Location;
    use dioxus_native::prelude::*;
    use dioxus_native::{DioxusDocument, DocumentConfig};

    use super::page::Page;
    use super::{
        Act, At, Focus, Listed, Near, Selection, Sought, State, Step, Tally, Took, hold,
        hold_scrolled, inside_key, item_key, landed, landing, letter_colour, motion, quoted_lines,
        reveal_across, search_said, seek, step_column, step_item, top_region, whole,
    };

    /// Regions `r0`, `r1`, … whose model text is `texts`.
    struct Regions {
        texts: Vec<&'static str>,
        mounted: RefCell<Vec<usize>>,
    }

    impl Listed for Regions {
        fn len(&self) -> usize {
            self.texts.len()
        }
        fn key(&self, index: usize) -> String {
            format!("r{index}")
        }
        fn index(&self, key: &str) -> Option<usize> {
            key.strip_prefix('r')?
                .parse()
                .ok()
                .filter(|index| *index < self.texts.len())
        }
        fn text(&self, index: usize) -> String {
            self.texts[index].to_owned()
        }
        fn stamp(&self, index: usize) -> u64 {
            index as u64
        }
        fn mount(&self, index: usize) -> Option<f64> {
            self.mounted.borrow_mut().push(index);
            None
        }
    }

    fn regions_of(texts: &[&'static str]) -> Regions {
        Regions {
            texts: texts.to_vec(),
            mounted: RefCell::new(Vec::new()),
        }
    }

    /// The page holding regions `from` on, each one line of `page`'s text.
    fn mounted(page: &[&'static str], from: usize) -> Page<'static> {
        let lines: Vec<[&str; 1]> = page.iter().map(|text| [*text]).collect();
        let roots: Vec<[&[&str]; 1]> = lines.iter().map(|line| [&line[..]]).collect();
        let regions: Vec<&[&[&str]]> = roots.iter().map(|root| &root[..]).collect();
        let mut page = Page::of(&regions);
        for (at, region) in page.regions.iter_mut().enumerate() {
            region.key = format!("r{}", from + at);
        }
        page
    }

    fn sought(
        page: &Page,
        listed: &Regions,
        query: &str,
        cursor: Option<(usize, Option<At>, bool)>,
        backward: bool,
    ) -> Option<Result<(String, usize), usize>> {
        let found = motion::find(page, query);
        seek(page, listed, &found, query, cursor, backward).map(|sought| match sought {
            Sought::Here(found) => Ok((page.region(found.anchor).key.clone(), found.anchor.offset)),
            Sought::Mount(index) => Err(index),
        })
    }

    const TEXTS: [&str; 8] = ["x", "a", "x b", "a", "a", "x", "a", "x"];

    /// With regions 2 to 4 in the page and the point on the `x` of 2, `n`
    /// goes past the page to the next region whose text has one, not round
    /// the page to the `x` it is on; `N` goes back past it the same way.
    #[test]
    fn a_search_goes_on_past_the_page_in_the_list_order() {
        let listed = regions_of(&TEXTS);
        let page = mounted(&TEXTS[2..5], 2);
        let on_x = Some((2, Some(At { root: 0, offset: 0 }), false));
        assert_eq!(sought(&page, &listed, "x", on_x, false), Some(Err(5)));
        assert_eq!(sought(&page, &listed, "x", on_x, true), Some(Err(0)));
        // A match on the page before the next unmounted one is the page's.
        assert_eq!(
            sought(&page, &listed, "b", on_x, false),
            Some(Ok(("r2".to_owned(), 2)))
        );
        assert_eq!(sought(&page, &listed, "zzz", on_x, false), None);
    }

    /// In a list, a search counts every region's matches: those off the
    /// page in their model text, and those of the region it landed in on
    /// the page, which may hold more than the model text does.
    #[test]
    fn a_search_in_a_list_counts_the_matches_off_the_page() {
        let listed = regions_of(&TEXTS);
        let page = mounted(&["x b x", "a", "a"], 2);
        let found = motion::find(&page, "x");
        let second = found[1];
        assert_eq!(second.anchor.offset, 4);
        let far = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let counts = Tally::default().counts(&listed, "x", far).unwrap();
        let said = |began, backward| {
            search_said(
                "x",
                landing(&page, &listed, &found, Some(second), began, backward)
                    .and_then(|landing| landing.landed(&listed, &counts)),
            )
        };
        // r0's x, then the page's two in r2, then r5's and r7's.
        assert_eq!(
            said(Some((2, Some(found[0].anchor))), false),
            "search: 3 of 5"
        );
        assert_eq!(said(Some((5, None)), false), "search wrapped · 3 of 5");
        assert_eq!(
            said(Some((2, Some(found[0].anchor))), true),
            "search wrapped · 3 of 5"
        );
        assert_eq!(said(Some((1, None)), true), "search wrapped · 3 of 5");
        assert_eq!(said(Some((0, None)), false), "search: 3 of 5");
        assert_eq!(landing(&page, &listed, &found, None, None, false), None);
    }

    /// Regions whose words have stamps, counting how often each is read.
    struct Stamped {
        texts: Vec<String>,
        stamps: RefCell<Vec<u64>>,
        read: RefCell<Vec<usize>>,
    }

    impl Listed for Stamped {
        fn len(&self) -> usize {
            self.texts.len()
        }
        fn key(&self, index: usize) -> String {
            format!("r{index}")
        }
        fn index(&self, key: &str) -> Option<usize> {
            key.strip_prefix('r')?.parse().ok()
        }
        fn text(&self, index: usize) -> String {
            self.read.borrow_mut().push(index);
            self.texts[index].clone()
        }
        fn stamp(&self, index: usize) -> u64 {
            self.stamps.borrow()[index]
        }
        fn mount(&self, _: usize) -> Option<f64> {
            None
        }
    }

    /// A search counts a region again only when its stamp changes, or the
    /// query does; words with one stamp are counted once; out of time, it
    /// says nothing and keeps on later.
    #[test]
    fn a_count_reads_a_region_again_only_when_its_stamp_changes() {
        let mut listed = Stamped {
            texts: vec!["x x".into(), "a".into(), "xx".into(), "x x".into()],
            stamps: RefCell::new(vec![10, 11, 12, 10]),
            read: RefCell::new(Vec::new()),
        };
        let far = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut tally = Tally::default();
        assert_eq!(tally.counts(&listed, "x", std::time::Instant::now()), None);
        assert!(listed.read.borrow().is_empty(), "no time, nothing read");
        assert_eq!(tally.counts(&listed, "x", far), Some(vec![2, 0, 2, 2]));
        assert_eq!(tally.counts(&listed, "x", far), Some(vec![2, 0, 2, 2]));
        assert_eq!(*listed.read.borrow(), [0, 1, 2], "each stamp read once");
        listed.texts[1] = "x".into();
        listed.stamps.borrow_mut()[1] = 13;
        assert_eq!(tally.counts(&listed, "x", far), Some(vec![2, 1, 2, 2]));
        assert_eq!(
            *listed.read.borrow(),
            [0, 1, 2, 1],
            "the region whose stamp changed"
        );
        // A stamp no region has any more is forgotten: its words coming
        // back are read again.
        listed.texts[1] = "a".into();
        listed.stamps.borrow_mut()[1] = 11;
        assert_eq!(tally.counts(&listed, "x", far), Some(vec![2, 0, 2, 2]));
        assert_eq!(listed.read.borrow().len(), 5, "the forgotten stamp");
        assert_eq!(tally.counts(&listed, "X", far), Some(vec![0, 0, 0, 0]));
        assert_eq!(listed.read.borrow().len(), 8, "another query: all again");
    }

    /// From the last region, a search goes round to the first; from the
    /// point in a region not in the page, a region between it and the page
    /// comes before the page's match.
    #[test]
    fn a_search_goes_round_the_list_and_not_over_what_is_between() {
        let listed = regions_of(&TEXTS);
        let page = mounted(&TEXTS[5..8], 5);
        let on_last = Some((7, Some(At { root: 2, offset: 0 }), false));
        assert_eq!(sought(&page, &listed, "x", on_last, false), Some(Err(0)));
        let off_page = Some((1, None, false));
        assert_eq!(sought(&page, &listed, "x", off_page, false), Some(Err(2)));
        // Only the page's own matches: round the page.
        let alone = regions_of(&TEXTS[5..8]);
        let page = mounted(&TEXTS[5..8], 0);
        let on_last = Some((2, Some(At { root: 2, offset: 0 }), false));
        assert_eq!(
            sought(&page, &alone, "x", on_last, false),
            Some(Ok(("r0".to_owned(), 0)))
        );
    }

    /// A region mounted for a match in its model text that the page does
    /// not show (Markdown's `**x**` drawn bold) is passed: the search goes
    /// on to the next, rather than mounting it again.
    #[test]
    fn a_region_whose_page_lacks_the_match_is_passed() {
        let listed = regions_of(&TEXTS);
        let page = mounted(&["b", "a", "a"], 2);
        assert_eq!(
            sought(&page, &listed, "x", Some((2, None, true)), false),
            Some(Err(5))
        );
    }

    /// Mail newest first in a window 100 px tall, each message 30 px;
    /// the context's count of messages more lands above.
    fn mail() -> Element {
        let more = use_context_provider(|| Signal::new(0usize));
        rsx! {
            div { id: "window", style: "height: 100px; overflow-y: auto",
                for index in (0..10 + more()).rev() {
                    div { key: "{index}", id: "m{index}", style: "height: 30px", "{index}" }
                }
            }
        }
    }

    fn regions(doc: &blitz_dom::BaseDocument) -> Vec<(String, blitz_dom::NodeId)> {
        (0..12)
            .filter_map(|index| {
                let node = doc.query_selector(&format!("#m{index}")).ok()??;
                Some((format!("m{index}"), node))
            })
            .collect()
    }

    #[test]
    fn the_region_at_the_window_top_stays_there_as_mail_lands_above_it() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(mail),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let window = doc.inner().query_selector("#window").unwrap().unwrap();
        // Scrolled 95 px: m9 to m7 fill 0 to 90, so m6 is at the top,
        // starting 5 px above the window.
        doc.inner_mut()
            .scroll_to(window, 0.0, 95.0, blitz_dom::ScrollBehavior::Instant);
        let held = top_region(&doc.inner(), &regions(&doc.inner()), window);
        assert_eq!(held, Some(("m6".to_owned(), -5.0)));

        // Two messages land above: 60 px more over m6.
        doc.vdom
            .in_scope(ScopeId::APP, || consume_context::<Signal<usize>>().set(2));
        doc.poll(None);
        let mut inner = doc.inner_mut();
        inner.resolve(0.0);
        let regions = regions(&inner);
        assert_eq!(regions.len(), 12);
        let (key, below) = held.unwrap();
        hold(&mut inner, &regions, window, &key, below);
        assert_eq!(inner.get_node(window).unwrap().scroll_offset().y, 155.0);
        assert_eq!(
            top_region(&inner, &regions, window),
            Some(("m6".to_owned(), -5.0))
        );
    }

    /// At the top a hold keeps nothing, though it kept a region before
    /// the window went there: the mail that lands above is in view.
    #[test]
    fn at_the_top_mail_landing_above_is_in_view() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(mail),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let window = doc.inner().query_selector("#window").unwrap().unwrap();
        doc.inner_mut()
            .scroll_to(window, 0.0, 95.0, blitz_dom::ScrollBehavior::Instant);
        let held = top_region(&doc.inner(), &regions(&doc.inner()), window).unwrap();
        // Back to the top, as a deal brings the thread back to its newest.
        doc.inner_mut()
            .scroll_to(window, 0.0, 0.0, blitz_dom::ScrollBehavior::Instant);
        doc.vdom
            .in_scope(ScopeId::APP, || consume_context::<Signal<usize>>().set(2));
        doc.poll(None);
        let mut inner = doc.inner_mut();
        inner.resolve(0.0);
        let regions = regions(&inner);
        hold_scrolled(&mut inner, &regions, window, &held.0, held.1);
        assert_eq!(inner.get_node(window).unwrap().scroll_offset().y, 0.0);
        let (top, _) = top_region(&inner, &regions, window).unwrap();
        assert_ne!(top, held.0, "the landed mail is at the top");
        // Scrolled, it holds as ever.
        inner.scroll_to(window, 0.0, 95.0, blitz_dom::ScrollBehavior::Instant);
        let kept = top_region(&inner, &regions, window).unwrap();
        hold_scrolled(&mut inner, &regions, window, &kept.0, kept.1);
        assert_eq!(top_region(&inner, &regions, window), Some(kept));
    }

    #[test]
    fn a_search_says_which_match_of_how_many_and_when_it_went_round() {
        let at = |root, offset| At { root, offset };
        let found: Vec<Selection> = [at(0, 0), at(0, 5), at(1, 2)]
            .into_iter()
            .map(|anchor| Selection {
                anchor,
                head: At {
                    offset: anchor.offset + 1,
                    ..anchor
                },
            })
            .collect();
        // Forward from between the first two: the second, not round.
        assert_eq!(
            search_said("x", landed(&found, Some(found[1]), Some(at(0, 1)), false)),
            "search: 2 of 3"
        );
        // Forward from past the last: round to the first.
        assert_eq!(
            search_said("x", landed(&found, Some(found[0]), Some(at(1, 4)), false)),
            "search wrapped · 1 of 3"
        );
        // Backward from before the first: round to the last.
        assert_eq!(
            search_said("x", landed(&found, Some(found[2]), Some(at(0, 0)), true)),
            "search wrapped · 3 of 3"
        );
        // Backward from the last: the second, not round.
        assert_eq!(
            search_said("x", landed(&found, Some(found[1]), Some(at(1, 2)), true)),
            "search: 2 of 3"
        );
        assert_eq!(
            search_said("x", landed(&[], None, None, false)),
            "search: no x"
        );
    }

    /// A line in red with `cd` in green.
    fn coloured() -> Element {
        rsx! {
            p { id: "line", style: "color: rgb(255, 0, 0)",
                "ab"
                span { style: "color: rgb(0, 128, 0)", "cd" }
                "ef"
            }
        }
    }

    #[test]
    fn the_point_is_in_the_colour_of_the_letter_under_it() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(coloured),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        doc.inner_mut().resolve(0.0);
        let doc = doc.inner();
        let line = doc.query_selector("#line").unwrap().unwrap();
        let red = peniko::Color::from_rgb8(255, 0, 0);
        let green = peniko::Color::from_rgb8(0, 128, 0);
        let colour = |offset| letter_colour(&doc, line, offset).map(|colour| colour.to_rgba8());
        // Either side of where the span starts and ends.
        assert_eq!(colour(1), Some(red.to_rgba8()));
        assert_eq!(colour(2), Some(green.to_rgba8()));
        assert_eq!(colour(3), Some(green.to_rgba8()));
        assert_eq!(colour(4), Some(red.to_rgba8()));
    }

    /// A strip 220 px wide of columns 100 px wide, 20 px apart, two 20 px
    /// lines high: two columns fill it.
    fn strip() -> Element {
        rsx! {
            div { id: "window", style: "height: 100px; overflow-y: auto",
                div {
                    id: "strip",
                    style: "width: 220px; height: 40px; overflow-x: auto; overflow-y: hidden; font-size: 16px; line-height: 20px",
                    div { style: "height: 100%; width: 220px; column-width: 100px; column-gap: 20px",
                        p { id: "p", style: "margin: 0",
                            "aaa bbb ccc ddd eee fff ggg hhh iii jjj kkk lll mmm nnn ooo ppp qqq rrr sss ttt"
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_strip_scrolls_sideways_to_the_column_of_the_line() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(strip),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let mut doc = doc.inner_mut();
        doc.resolve(0.0);
        let window = doc.query_selector("#window").unwrap().unwrap();
        let strip = doc.query_selector("#strip").unwrap().unwrap();
        let p = doc.query_selector("#p").unwrap().unwrap();
        let left = doc.get_client_bounding_rect(strip).unwrap().x as f32;
        let scrolled =
            |doc: &blitz_dom::BaseDocument| doc.get_node(strip).unwrap().scroll_offset().x;
        // A line in the first column shows whole: nothing moves.
        reveal_across(&mut doc, p, window, (left, left + 100.0));
        assert_eq!(scrolled(&doc), 0.0);
        // The second, 120 to 220, shows whole too.
        reveal_across(&mut doc, p, window, (left + 120.0, left + 220.0));
        assert_eq!(scrolled(&doc), 0.0);
        // The third, 240 to 340, past the right edge: in by one column, to
        // rest on the second's left edge, not by two to its own.
        reveal_across(&mut doc, p, window, (left + 240.0, left + 340.0));
        assert_eq!(scrolled(&doc), 120.0);
        // Back in the first, now 120 px left of where it was: in at the
        // left edge.
        reveal_across(&mut doc, p, window, (left - 120.0, left - 20.0));
        assert_eq!(scrolled(&doc), 0.0);
        // The last, 360 to 460, beside the one before it.
        reveal_across(&mut doc, p, window, (left + 360.0, left + 460.0));
        assert_eq!(scrolled(&doc), 240.0);
    }

    struct Pressed(Key);

    impl ModifiersInteraction for Pressed {
        fn modifiers(&self) -> Modifiers {
            Modifiers::empty()
        }
    }

    impl HasKeyboardData for Pressed {
        fn key(&self) -> Key {
            self.0.clone()
        }

        fn code(&self) -> Code {
            Code::Unidentified
        }

        fn location(&self) -> Location {
            Location::Standard
        }

        fn is_auto_repeating(&self) -> bool {
            false
        }

        fn is_composing(&self) -> bool {
            false
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    /// What `key` is to a reader whose focus is `focus`, the state as `v`
    /// and a pending `f` leave it.
    fn took(state: &mut State, focus: &Focus, key: Key) -> Took {
        let key = KeyboardData::new(Pressed(key));
        let character = match key.key() {
            Key::Character(c) => Some(c),
            _ => None,
        };
        let waiting = state.pending.take();
        let count = state.count.take();
        match focus.inside() {
            true => inside_key(
                state,
                waiting,
                character.as_deref(),
                count,
                &key,
                false,
                false,
            ),
            false => item_key(
                state,
                waiting,
                character.as_deref(),
                count,
                &key,
                false,
                focus,
            ),
        }
    }

    /// `enter` on a message steps into it and one `escape` back out onto
    /// the same message, even with the letter `f` waits on still to come;
    /// above the messages, `enter` is not the reader's.
    #[test]
    fn enter_steps_into_a_message_and_one_escape_back_onto_it() {
        let mut state = State::new();
        let on = Focus::On("r1".to_owned());
        assert_eq!(
            took(&mut state, &on, Key::Named(NamedKey::Enter)),
            Took::Act(Act::Enter)
        );
        let inside = on.stepped_in().unwrap();
        assert_eq!(inside, Focus::In("r1".to_owned()));
        // `f` inside is find, waiting on its letter.
        assert_eq!(
            took(&mut state, &inside, Key::Character("f".into())),
            Took::Waits
        );
        assert_eq!(
            took(&mut state, &inside, Key::Named(NamedKey::Escape)),
            Took::Act(Act::Out)
        );
        assert_eq!(inside.stepped_out(), Some(on));
        assert_eq!(
            took(&mut state, &Focus::Above, Key::Named(NamedKey::Enter)),
            Took::Not
        );
        assert_eq!(Focus::Above.stepped_in(), None);
    }

    /// A window 100 px tall over the newest message, 30 px, one 250 px
    /// tall, taller than the window, and the oldest, 30 px.
    fn tall() -> Element {
        rsx! {
            div { id: "window", style: "height: 100px; overflow-y: auto",
                div { id: "m0", style: "height: 30px", "0" }
                div { id: "m1", style: "height: 250px", "1" }
                div { id: "m2", style: "height: 30px", "2" }
            }
        }
    }

    /// `j` steps from above the messages onto the newest, reads a message
    /// taller than the window through a window less a row at a time before
    /// it steps on, and stays on the last; `k` reads it back up the same
    /// way, and from the newest goes above them all, to the draft.
    #[test]
    fn j_and_k_step_the_messages_reading_a_tall_one_through() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(tall),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let mut doc = doc.inner_mut();
        doc.resolve(0.0);
        let window = doc.query_selector("#window").unwrap().unwrap();
        let regions: Vec<(String, blitz_dom::NodeId)> = (0..3)
            .map(|index| {
                let node = doc.query_selector(&format!("#m{index}")).unwrap().unwrap();
                (format!("m{index}"), node)
            })
            .collect();
        let order: Vec<String> = regions.iter().map(|(key, _)| key.clone()).collect();
        let near = Near {
            order: &order,
            regions: &regions,
            listed: None,
        };
        let mut on: Option<String> = None;
        let mut steps = Vec::new();
        let mut step = |doc: &mut blitz_dom::BaseDocument, down: bool| {
            let step = step_item(doc, near, Some(window), on.as_deref(), down, 20.0);
            if let Step::To(to) = &step {
                on = to.clone();
            }
            let scrolled = doc.get_node(window).unwrap().scroll_offset().y;
            steps.push((step, scrolled));
        };
        for _ in 0..6 {
            step(&mut doc, true);
        }
        for _ in 0..6 {
            step(&mut doc, false);
        }
        let to = |key: &str| Step::To(Some(key.to_owned()));
        assert_eq!(
            steps,
            [
                (to("m0"), 0.0),
                // The tall one's top at the window's top, then 80 px at a
                // time until its foot shows.
                (to("m1"), 30.0),
                (Step::Through, 110.0),
                (Step::Through, 180.0),
                (to("m2"), 210.0),
                (Step::Stay, 210.0),
                // Up onto it: its foot at the window's foot.
                (to("m1"), 180.0),
                (Step::Through, 100.0),
                (Step::Through, 30.0),
                (to("m0"), 0.0),
                (Step::To(None), 0.0),
                (Step::Stay, 0.0),
            ]
        );
    }

    /// `h` and `l` move the strip one column at a time, resting on the
    /// columns' left edges, and stay at either end: at the right, the
    /// last two columns fill it.
    #[test]
    fn h_and_l_step_the_strip_a_column_and_stop_at_its_ends() {
        let mut doc = DioxusDocument::new(
            VirtualDom::new(strip),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let mut doc = doc.inner_mut();
        doc.resolve(0.0);
        let window = doc.query_selector("#window").unwrap().unwrap();
        let strip = doc.query_selector("#strip").unwrap().unwrap();
        let mut moves = Vec::new();
        for right in [true, true, true, true, false, false, false] {
            step_column(&mut doc, window, right, 1);
            moves.push(doc.get_node(strip).unwrap().scroll_offset().x);
        }
        assert_eq!(moves, [120.0, 240.0, 240.0, 240.0, 120.0, 0.0, 0.0]);
        // A count steps several columns at once.
        step_column(&mut doc, window, true, 2);
        assert_eq!(doc.get_node(strip).unwrap().scroll_offset().x, 240.0);
        step_column(&mut doc, window, false, 2);
        assert_eq!(doc.get_node(strip).unwrap().scroll_offset().x, 0.0);
    }

    /// Indented lists and code blocks inside columns do not add false
    /// horizontal stops: `l` and `h` move strictly column to column.
    #[test]
    fn h_and_l_ignore_indented_blocks_inside_columns() {
        fn indented_strip() -> Element {
            rsx! {
                div { id: "window", style: "height: 100px; overflow-y: auto",
                    div {
                        id: "strip",
                        style: "width: 220px; height: 40px; overflow-x: auto; overflow-y: hidden; column-width: 100px; column-gap: 20px; font-size: 16px; line-height: 20px",
                        p { style: "margin: 0", "one" }
                        p { style: "margin: 0; padding-left: 24px", "indented" }
                        p { style: "margin: 0; padding-left: 12px", "three" }
                        p { style: "margin: 0; padding-left: 36px", "four" }
                        p { style: "margin: 0", "five" }
                        p { style: "margin: 0; padding-left: 18px", "six" }
                        p { style: "margin: 0", "seven" }
                        p { style: "margin: 0", "eight" }
                    }
                }
            }
        }
        let mut doc = DioxusDocument::new(
            VirtualDom::new(indented_strip),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Dark)),
                ..Default::default()
            },
        );
        doc.initial_build();
        let mut doc = doc.inner_mut();
        doc.resolve(0.0);
        let window = doc.query_selector("#window").unwrap().unwrap();
        let strip = doc.query_selector("#strip").unwrap().unwrap();
        let mut moves = Vec::new();
        for right in [true, true, false, false] {
            step_column(&mut doc, window, right, 1);
            moves.push(doc.get_node(strip).unwrap().scroll_offset().x);
        }
        assert_eq!(moves, [120.0, 240.0, 120.0, 0.0]);
    }

    /// `y` takes a message whole as its list holds it, not as the page
    /// shows it; `>` quotes each of its lines, blank ones too.
    #[test]
    fn a_message_is_copied_and_quoted_whole() {
        let listed = regions_of(&["first line\n\nlast *line*", "other"]);
        let page = mounted(&["first line last line"], 0);
        assert_eq!(
            whole(&page, Some(&listed), "r0").as_deref(),
            Some("first line\n\nlast *line*")
        );
        assert_eq!(
            whole(&page, None, "r0").as_deref(),
            Some("first line last line")
        );
        assert_eq!(whole(&page, Some(&listed), "r9"), None);
        assert_eq!(
            quoted_lines("first line\n\nlast *line*\n"),
            ("> first line\n> \n> last *line*\n".to_owned(), 3)
        );
    }

    /// Where the reader was left reads back as it was written, to the
    /// fraction of a pixel, so a screen kept across a restart is back
    /// where it was.
    #[test]
    fn where_the_reader_was_left_reads_back_as_written() {
        let spot = |offset| super::Spot {
            region: "m7".into(),
            root: 1,
            offset,
        };
        let left = super::Left {
            focus: Focus::In("m7".into()),
            selection: Some(super::Kept {
                anchor: spot(3),
                head: spot(11),
            }),
            scrolled: 1234.5625,
            held: Some(("m6".into(), -17.25)),
        };
        let bytes = senax_encoder::encode(&left).unwrap();
        let back: super::Left = senax_encoder::decode(&mut &bytes[..]).unwrap();
        assert_eq!(back, left);
    }
}

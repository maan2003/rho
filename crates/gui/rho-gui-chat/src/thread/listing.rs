//! The thread's messages as the reader reaches them, each a region: only
//! those near the view are in the page, in a [`ListWindow`] whose items
//! are the messages, each with the lines under it; the reader reaches the
//! rest through the model ([`Listed`]).
//!
//! The regions are kept as the thread changes: a message that came, or
//! one whose `Rc` changed, is made again, and the rest are left as they
//! were, so mail coming into a long thread costs what it changed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_chat::ThreadId;
use rho_gui_frame::{Item, Items, ListWindow};
use rho_gui_reading::Listed;
use rho_notes::note::NoteId;

use super::flashes::{self, Earlier};
use super::{Reply, tangent_line};
use crate::view::{Messages, Shown, Standing, text_rows};

/// A row of the thread, as the frame's tokens say (`--row`).
const ROW: f64 = 24.0;

/// About the tallest a message's words are drawn: one taller in a column
/// reads in columns no taller than the thread's visible height
/// (`chat.css`), about this in a laptop's window.
const COLUMNS_AT_MOST: f64 = 26.0 * ROW;

/// How many items a run of the window's holds.
const RUN: usize = 64;

/// Every private reply, by the message it is written under.
pub(super) type Replies = Rc<HashMap<ThreadId, Vec<Reply>>>;

/// Every message of a thread, kept as they change. They are kept oldest
/// first, the window's numbering; the reader reads them top to bottom,
/// newest first.
#[derive(Default)]
pub(super) struct Regions {
    /// The messages they are made of, oldest first.
    shown: Messages,
    /// The stamp of each message's words ([`Listed::stamp`]).
    stamps: Vec<u64>,
    /// Each message by its key.
    index: HashMap<String, usize>,
    /// The window's items: each message, with how tall it is thought to be
    /// with the lines under it.
    items: Vec<Item>,
    /// The same, in runs of [`RUN`] for the window: a change makes again
    /// the run it is in and those after it, and leaves the rest the same
    /// `Rc`, which the window passes over.
    runs: Vec<Rc<[Item]>>,
    /// The replies they were made with, and the one being written, which
    /// is the editor's.
    replied: Option<(Replies, Option<NoteId>)>,
}

impl Regions {
    /// Follows the messages `shown`, in reading order, with the private
    /// replies under them but the one being `written`: those that came
    /// or changed are made again. New replies make every message again.
    pub(super) fn follow(&mut self, shown: &Messages, replies: &Replies, written: Option<NoteId>) {
        let replied = Some((replies.clone(), written));
        let same_replies = matches!(
            (&self.replied, &replied),
            (Some((was, was_written)), Some((now, now_written)))
                if Rc::ptr_eq(was, now) && was_written == now_written
        );
        self.replied = replied;
        let kept = self.shown.len();
        let len = shown.len();
        // The messages the same at the start and at the end.
        let (start, end) = match same_replies {
            true => {
                let start = same_start(&self.shown, shown);
                let end = same_end(&self.shown, shown).min(kept.min(len) - start);
                (start, end)
            }
            false => (0, 0),
        };
        if start == kept && start == len {
            self.shown = shown.clone();
            return;
        }
        for message in self.shown.iter().skip(start).take(kept - end - start) {
            self.index.remove(&message.key);
        }
        let now: Vec<&Rc<Shown>> = shown.iter().skip(start).take(len - start - end).collect();
        let items: Vec<Item> = now
            .iter()
            .map(|message| {
                let replies = super::replies_of(replies, message)
                    .into_iter()
                    .filter(|reply| written != Some(reply.note));
                made(message, replies)
            })
            .collect();
        self.stamps.splice(
            start..kept - end,
            now.iter().map(|message| message_stamp(message)),
        );
        self.items.splice(start..kept - end, items);
        self.shown = shown.clone();
        // Those made again join the index, and those after them move by as
        // many messages as came or went.
        let upto = match len == kept {
            true => len - end,
            false => len,
        };
        for (at, message) in self.shown.iter().enumerate().take(upto).skip(start) {
            self.index.insert(message.key.clone(), at);
        }
        self.runs.truncate(start / RUN);
        while let Some(run) = self
            .items
            .get(self.runs.len() * RUN..)
            .filter(|rest| !rest.is_empty())
        {
            let run: Rc<[Item]> = run[..run.len().min(RUN)].into();
            self.runs.push(run);
        }
    }

    /// The window's items, oldest first.
    pub(super) fn items(&self) -> Items {
        self.runs.iter().cloned().collect()
    }

    /// The message `item` from the top.
    fn message(&self, item: usize) -> &Rc<Shown> {
        self.shown.get(item).expect("every item is a message")
    }

    /// How many regions there are: a message each.
    fn len(&self) -> usize {
        self.shown.len()
    }

    /// The item of the region `index`, top to bottom: the newest message
    /// is the first region and the last item.
    fn item(&self, index: usize) -> usize {
        self.len() - 1 - index
    }

    fn key(&self, index: usize) -> String {
        self.message(self.item(index)).key.clone()
    }

    fn index(&self, key: &str) -> Option<usize> {
        Some(self.len() - 1 - *self.index.get(key)?)
    }

    /// A message's words as it was written, its Markdown: what a search
    /// reads and `y` copies.
    fn text(&self, index: usize) -> String {
        self.message(self.item(index)).text.clone()
    }

    fn stamp(&self, index: usize) -> u64 {
        self.stamps[self.item(index)]
    }
}

/// How many messages `was` and `now` start with, the same `Rc` each; a
/// run the same `Rc` is passed over whole.
fn same_start(was: &Messages, now: &Messages) -> usize {
    let whole: usize = was
        .runs()
        .iter()
        .zip(now.runs())
        .take_while(|(was, now)| Rc::ptr_eq(was, now))
        .map(|(run, _)| run.len())
        .sum();
    whole
        + was
            .iter()
            .skip(whole)
            .zip(now.iter().skip(whole))
            .take_while(|(was, now)| Rc::ptr_eq(was, now))
            .count()
}

/// How many messages `was` and `now` end with, the same `Rc` each; a run
/// the same `Rc` is passed over whole.
fn same_end(was: &Messages, now: &Messages) -> usize {
    let whole: usize = was
        .runs()
        .iter()
        .rev()
        .zip(now.runs().iter().rev())
        .take_while(|(was, now)| Rc::ptr_eq(was, now))
        .map(|(run, _)| run.len())
        .sum();
    whole
        + was
            .iter()
            .rev()
            .skip(whole)
            .zip(now.iter().rev().skip(whole))
            .take_while(|(was, now)| Rc::ptr_eq(was, now))
            .count()
}

/// The stamp of a message region's words: which message, at which
/// version, and the voice read above it.
fn message_stamp(message: &Shown) -> u64 {
    let mut stamp = DefaultHasher::new();
    (&message.key, message.version, &message.voice).hash(&mut stamp);
    stamp.finish()
}

/// `message`'s item, with the lines under it, `replies` among them.
fn made(message: &Rc<Shown>, replies: impl Iterator<Item = Reply>) -> Item {
    let mut lines = Vec::new();
    let mut height = message_height(message);
    if let Some(flashes::Flash {
        earlier: Some(earlier),
        ..
    }) = message.flash
    {
        lines.push(earlier_line(earlier));
        height += 2.0 * ROW;
    }
    for reply in replies {
        height += (2 + text_rows(&reply.body)) as f64 * ROW;
        lines.push(format!("{}\n{}", reply.head(), reply.body));
    }
    if let Some(tangent) = &message.tangent {
        lines.push(tangent_line(tangent));
        height += 2.0 * ROW;
    }
    Item {
        key: message.key.as_str().into(),
        estimate: height,
        stamp: drawn_stamp(message, &lines),
    }
}

/// The stamp of what a message's row draws: its words, the name line
/// above them, how it stands, and the lines under it; the window draws
/// the row again when it changes.
fn drawn_stamp(message: &Shown, lines: &[String]) -> u64 {
    let mut stamp = DefaultHasher::new();
    (
        &message.key,
        message.version,
        &message.text,
        &message.voice,
        &message.standing,
        lines,
    )
        .hash(&mut stamp);
    stamp.finish()
}

/// What an agent's fold line of earlier flashes reads.
pub(super) fn earlier_line(earlier: Earlier) -> String {
    let sign = if earlier.open { "−" } else { "+" };
    format!("{sign}{} earlier", earlier.count)
}

/// About how tall a message is drawn, with the row under it: its words
/// wrapped at its measure, up to [`COLUMNS_AT_MOST`].
fn message_height(message: &Shown) -> f64 {
    let words = (message.rows as f64 * ROW).min(COLUMNS_AT_MOST);
    let voice = message.voice.as_ref().map_or(0.0, |_| ROW);
    let standing = match message.standing {
        Standing::Logged | Standing::Sending => 0.0,
        _ => ROW,
    };
    let below = match message.flash.and_then(|flash| flash.earlier) {
        // The fold line under it has the row.
        Some(_) => 0.0,
        None => ROW,
    };
    voice + words + standing + below
}

/// The thread's regions for the reader, those the window has not drawn
/// reached through it.
pub(super) struct Listing {
    pub(super) regions: Rc<RefCell<Regions>>,
    /// The window's items, which follow the thread: read first, so the
    /// regions are the thread's as it is.
    pub(super) items: Memo<Items>,
    pub(super) window: ListWindow,
}

impl Listing {
    fn regions(&self) -> std::cell::Ref<'_, Regions> {
        self.items.peek();
        self.regions.borrow()
    }
}

impl Listed for Listing {
    fn len(&self) -> usize {
        self.regions().len()
    }

    fn key(&self, index: usize) -> String {
        self.regions().key(index)
    }

    fn index(&self, key: &str) -> Option<usize> {
        self.regions().index(key)
    }

    fn text(&self, index: usize) -> String {
        self.regions().text(index)
    }

    fn stamp(&self, index: usize) -> u64 {
        self.regions().stamp(index)
    }

    fn mount(&self, index: usize) -> Option<f64> {
        let item = self.regions().item(index);
        self.window.around(item)
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{Address, AgentId, AgentIdDomain, UnixMs};

    use super::*;
    use crate::view::Tangent;

    fn message(key: &str, text: &str) -> Shown {
        Shown {
            key: key.to_owned(),
            id: None,
            voice: None,
            from: Address::User,
            at: UnixMs(0),
            text: text.to_owned(),
            version: 0,
            rows: text_rows(text),
            images: Vec::new(),
            standing: Standing::Logged,
            flash: None,
            tangent: None,
        }
    }

    /// `shown` in runs of two, each run the same `Rc` as the one of `was`
    /// that holds the same messages.
    fn runs(was: &Messages, shown: &[Rc<Shown>]) -> Messages {
        Messages::new(
            shown
                .chunks(2)
                .map(|now| {
                    was.runs()
                        .iter()
                        .find(|was| {
                            was.len() == now.len()
                                && was.iter().zip(now).all(|(was, now)| Rc::ptr_eq(was, now))
                        })
                        .cloned()
                        .unwrap_or_else(|| now.into())
                })
                .collect(),
        )
    }

    fn followed(shown: &[Rc<Shown>], replies: &Replies) -> Regions {
        let mut regions = Regions::default();
        regions.follow(&runs(&Messages::default(), shown), replies, None);
        regions
    }

    /// Each region top to bottom, with its message's place, oldest first.
    fn read(regions: &Regions) -> Vec<(String, usize)> {
        (0..regions.len())
            .map(|at| (regions.key(at), regions.item(at)))
            .collect()
    }

    /// A message region's stamp is its own message's after a message
    /// came between two and another was edited, and an edit changes it.
    #[test]
    fn a_message_region_keeps_its_own_messages_stamp() {
        let (a, c) = (Rc::new(message("a", "one")), Rc::new(message("c", "three")));
        let replies = Replies::default();
        let mut regions = followed(&[a.clone(), c.clone()], &replies);
        let b = Rc::new(message("b", "two"));
        let edited = Rc::new(Shown {
            version: 1,
            ..(*c).clone()
        });
        regions.follow(
            &runs(
                &regions.shown.clone(),
                &[a.clone(), b.clone(), edited.clone()],
            ),
            &replies,
            None,
        );
        let stamps: Vec<u64> = (0..regions.len()).map(|at| regions.stamp(at)).collect();
        let newest_first = [&edited, &b, &a].map(|message| message_stamp(message));
        assert_eq!(stamps, newest_first);
        assert_ne!(message_stamp(&c), message_stamp(&edited));
    }

    /// Three messages, oldest first: the regions go newest first, a
    /// message each, and what is under a message, its fold line, a tangent
    /// line or a private reply, is no region of its own: the focus steps
    /// from message to message. A region's text is the message's words as
    /// written, not the name line above them.
    #[test]
    fn the_regions_are_the_messages_top_to_bottom() {
        let agent = AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let note = NoteId(uuid::Uuid::from_u128(7));
        let mut middle = message("b", "two");
        middle.voice = Some("eng-pip".to_owned());
        middle.flash = Some(flashes::Flash {
            agent,
            earlier: Some(Earlier {
                count: 2,
                open: false,
            }),
        });
        middle.tangent = Some(Tangent {
            name: "aside".to_owned(),
            messages: 3,
            newest: UnixMs(0),
        });
        let mut a = message("a", "one");
        a.id = Some(ThreadId {
            host: rho_agent_types::EndpointId([1; 32]),
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(1)),
        });
        let replies: Replies = Rc::new(HashMap::from([(
            a.id.unwrap(),
            vec![Reply {
                note,
                when: "now".to_owned(),
                body: "mine".to_owned(),
            }],
        )]));
        let shown = [a, middle, message("c", "three")].map(Rc::new);
        let regions = followed(&shown, &replies);
        let key = |key: &str, item| (key.to_owned(), item);
        assert_eq!(read(&regions), [key("c", 2), key("b", 1), key("a", 0)]);
        let keys: Vec<_> = regions
            .items()
            .iter()
            .flat_map(|run| run.iter())
            .map(|item| item.key.to_string())
            .collect();
        assert_eq!(keys, ["a", "b", "c"]);
        assert_eq!(regions.index("a"), Some(2));
        assert_eq!(regions.index("c"), Some(0));
        assert_eq!(regions.text(1), "two");
        assert_eq!(regions.text(2), "one");
        // The reply under `a` is in its item's height, not a region.
        let unreplied = followed(&shown, &Replies::default());
        let height = |regions: &Regions| regions.items()[0][0].estimate;
        assert_eq!(height(&regions) - height(&unreplied), 3.0 * ROW);
    }

    /// Regions kept as the thread changes read as regions made afresh:
    /// a message that comes, one changed, a line that moves from one
    /// message to another, one that goes, and one that comes in between.
    #[test]
    fn kept_regions_are_those_made_afresh() {
        let agent = AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let replies: Replies = Rc::default();
        let flash = |key: &str, earlier: Option<usize>| {
            let mut flash = message(key, key);
            flash.flash = Some(flashes::Flash {
                agent,
                earlier: earlier.map(|count| Earlier { count, open: false }),
            });
            Rc::new(flash)
        };
        let (a, b, c) = (
            Rc::new(message("a", "one")),
            Rc::new(message("b", "two")),
            Rc::new(message("c", "three")),
        );
        let (f1, f2) = (flash("f1", None), flash("f2", Some(1)));
        let steps: Vec<Vec<Rc<Shown>>> = vec![
            vec![a.clone(), b.clone()],
            // One comes.
            vec![a.clone(), b.clone(), flash("f1", None)],
            // Another flash: the fold line moves to it.
            vec![a.clone(), b.clone(), f1.clone(), f2.clone()],
            // The first is edited to say more.
            vec![
                Rc::new(message("a", &"long ".repeat(50))),
                b.clone(),
                f1.clone(),
                f2.clone(),
            ],
            // One goes from the middle, one comes in its place.
            vec![a.clone(), c.clone(), f2.clone()],
            // One comes between: those after it move.
            vec![a.clone(), b.clone(), c.clone(), f2.clone()],
            // The first is edited: the run at the end is the same, and
            // so is the message before it.
            vec![
                Rc::new(message("a", "one, edited")),
                b.clone(),
                c.clone(),
                f2.clone(),
            ],
            // One goes between.
            vec![a.clone(), c.clone(), f2.clone()],
            vec![],
        ];
        let mut kept = Regions::default();
        for (step, shown) in steps.iter().enumerate() {
            kept.follow(&runs(&kept.shown.clone(), shown), &replies, None);
            let fresh = followed(shown, &replies);
            assert_eq!(read(&kept), read(&fresh), "step {step}");
            assert_eq!(kept.items(), fresh.items(), "step {step}");
            let texts = |regions: &Regions| -> Vec<String> {
                (0..regions.len()).map(|at| regions.text(at)).collect()
            };
            assert_eq!(texts(&kept), texts(&fresh), "step {step}");
            let stamps = |regions: &Regions| -> Vec<u64> {
                (0..regions.len()).map(|at| regions.stamp(at)).collect()
            };
            assert_eq!(stamps(&kept), stamps(&fresh), "step {step}");
            for at in 0..fresh.len() {
                assert_eq!(kept.index(&fresh.key(at)), Some(at), "step {step}");
            }
            assert_eq!(kept.index.len(), fresh.index.len(), "step {step}");
        }
    }

    /// A message's item is stamped with what its row draws: the same
    /// message made again keeps its stamp, and its words, its name line,
    /// how it stands, its fold line and a reply under it each move it.
    #[test]
    fn a_messages_item_is_stamped_with_what_its_row_draws() {
        let agent = AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let stamp = |message: Shown, replies: Vec<Reply>| {
            made(&Rc::new(message), replies.into_iter()).stamp
        };
        let base = || {
            let mut flash = message("a", "one");
            flash.flash = Some(flashes::Flash {
                agent,
                earlier: Some(Earlier {
                    count: 1,
                    open: false,
                }),
            });
            flash
        };
        let reply = Reply {
            note: NoteId(uuid::Uuid::from_u128(7)),
            when: "now".to_owned(),
            body: "mine".to_owned(),
        };
        let was = stamp(base(), Vec::new());
        assert_eq!(stamp(base(), Vec::new()), was, "made again");
        let changed = [
            Shown {
                text: "one, edited".to_owned(),
                ..base()
            },
            Shown {
                voice: Some("eng-pip".to_owned()),
                ..base()
            },
            Shown {
                standing: Standing::TakenBack,
                ..base()
            },
            Shown {
                flash: Some(flashes::Flash {
                    agent,
                    earlier: Some(Earlier {
                        count: 2,
                        open: false,
                    }),
                }),
                ..base()
            },
        ];
        for message in changed {
            assert_ne!(stamp(message.clone(), Vec::new()), was, "{message:?}");
        }
        assert_ne!(stamp(base(), vec![reply]), was, "a reply under it");
    }

    /// A message taller than its columns can be is estimated as tall as
    /// they are at most; the lines under a message add to its item.
    #[test]
    fn a_message_is_estimated_by_its_wrapped_rows() {
        let long = "word ".repeat(40);
        let mut tangent = message("t", "one");
        tangent.tangent = Some(Tangent {
            name: "aside".to_owned(),
            messages: 1,
            newest: UnixMs(0),
        });
        let shown = [
            message("short", "one\ntwo"),
            message("wraps", &long),
            message("tall", &"line\n".repeat(30)),
            tangent,
        ]
        .map(Rc::new);
        let regions = followed(&shown, &Rc::default());
        // Oldest first. Each has the row under it.
        let rows: Vec<f64> = regions
            .items()
            .iter()
            .flat_map(|run| run.iter())
            .map(|item| item.estimate / ROW)
            .collect();
        // 200 letters wrap to 3 rows of 80.
        assert_eq!(
            rows,
            [
                2.0 + 1.0,
                3.0 + 1.0,
                COLUMNS_AT_MOST / ROW + 1.0,
                1.0 + 1.0 + 2.0,
            ]
        );
    }
}

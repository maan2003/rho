//! The thread's regions as the reader reaches them: only the messages
//! near the view are in the page, in a [`ListWindow`] whose items are the
//! messages, each with the lines under it; the reader reaches the rest
//! through the model ([`Listed`]).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use dioxus_native::prelude::*;
use rho_gui_frame::ListWindow;
use rho_gui_reading::Listed;

use super::flashes::{self, Earlier};
use super::{Reply, reply_region, tangent_line, tangent_region};
use crate::view::{Opened, Shown, Standing, text_rows};

/// A row of the thread, as the frame's tokens say (`--row`).
const ROW: f64 = 24.0;

/// About the tallest a message's words are drawn: one taller in a column
/// reads in columns no taller than the thread's visible height
/// (`chat.css`), about this in a laptop's window.
const COLUMNS_AT_MOST: f64 = 26.0 * ROW;

/// Every region of a thread in reading order, top to bottom: each
/// message, newest first, then the lines under it.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Regions {
    regions: Vec<Region>,
    index: HashMap<String, usize>,
    /// Each message's key, top to bottom: the window's items.
    pub(super) items: Rc<[String]>,
    /// About how tall each message is, with the lines under it, until it
    /// is drawn and measured.
    estimates: Vec<f64>,
}

#[derive(Debug, PartialEq)]
struct Region {
    key: String,
    /// The message it is or is under, as an index into the items.
    item: usize,
    /// Its words as the model holds them.
    words: Words,
}

impl Region {
    fn line(item: usize, key: String, words: String) -> Self {
        Region {
            key,
            item,
            words: Words::Line(words),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Words {
    /// A message's: the item's own, read off the thread when asked, with
    /// the stamp of its words and its voice's ([`Listed::stamp`]).
    Message { stamp: u64 },
    /// A line under it, said whole.
    Line(String),
}

impl Regions {
    /// The regions of the messages `shown` in reading order, each with
    /// the private replies that hang under it.
    pub(super) fn of(shown: &[Rc<Shown>], replies: impl Fn(&Shown) -> Vec<Reply>) -> Self {
        let mut regions = Vec::new();
        let mut items = Vec::with_capacity(shown.len());
        let mut estimates = Vec::with_capacity(shown.len());
        for (item, message) in shown.iter().rev().enumerate() {
            items.push(message.key.clone());
            regions.push(Region {
                key: message.key.clone(),
                item,
                words: Words::Message {
                    stamp: message_stamp(message),
                },
            });
            let mut height = message_height(message);
            if let Some(flashes::Flash {
                agent,
                earlier: Some(earlier),
            }) = message.flash
            {
                regions.push(Region::line(
                    item,
                    flashes::earlier_region(agent),
                    earlier_line(earlier),
                ));
                height += 2.0 * ROW;
            }
            for reply in replies(message) {
                let words = format!("{}\n{}", reply.head(), reply.body);
                regions.push(Region::line(item, reply_region(reply.note), words));
                height += (2 + text_rows(&reply.body)) as f64 * ROW;
            }
            if let Some(tangent) = &message.tangent {
                regions.push(Region::line(
                    item,
                    tangent_region(&message.key),
                    tangent_line(tangent),
                ));
                height += 2.0 * ROW;
            }
            estimates.push(height);
        }
        let index = regions
            .iter()
            .enumerate()
            .map(|(at, region)| (region.key.clone(), at))
            .collect();
        Regions {
            regions,
            index,
            items: items.into(),
            estimates,
        }
    }

    pub(super) fn estimate(&self, item: usize) -> f64 {
        self.estimates.get(item).copied().unwrap_or(ROW)
    }
}

/// The stamp of a message region's words: which message, at which
/// version, and the voice read above it.
fn message_stamp(message: &Shown) -> u64 {
    let mut stamp = DefaultHasher::new();
    (&message.key, message.version, &message.voice).hash(&mut stamp);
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
    pub(super) regions: Memo<Rc<Regions>>,
    /// The thread's name, its messages in reading order, oldest first,
    /// and how far it read: what `regions` is made of.
    pub(super) opened: Memo<Option<Opened>>,
    pub(super) window: ListWindow,
}

impl Listed for Listing {
    fn len(&self) -> usize {
        self.regions.peek().regions.len()
    }

    fn key(&self, index: usize) -> String {
        self.regions.peek().regions[index].key.clone()
    }

    fn index(&self, key: &str) -> Option<usize> {
        self.regions.peek().index.get(key).copied()
    }

    fn text(&self, index: usize) -> String {
        let regions = self.regions.peek();
        let region = &regions.regions[index];
        match &region.words {
            Words::Line(words) => words.clone(),
            Words::Message { .. } => {
                let opened = self.opened.peek();
                let (_, shown, _) = opened
                    .as_ref()
                    .expect("the regions are the opened thread's");
                let message = &shown[shown.len() - 1 - region.item];
                match &message.voice {
                    Some(voice) => format!("{voice}\n{}", message.text),
                    None => message.text.clone(),
                }
            }
        }
    }

    fn stamp(&self, index: usize) -> u64 {
        match &self.regions.peek().regions[index].words {
            // A line's words are short: they are their own stamp.
            Words::Line(words) => {
                let mut stamp = DefaultHasher::new();
                words.hash(&mut stamp);
                stamp.finish()
            }
            Words::Message { stamp } => *stamp,
        }
    }

    fn mount(&self, index: usize) -> Option<f64> {
        let item = self.regions.peek().regions.get(index)?.item;
        self.window.around(item)
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_types::{Address, AgentId, AgentIdDomain, UnixMs};
    use rho_notes::note::NoteId;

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

    /// Three messages, oldest first: the regions go newest first, each
    /// message before the lines under it, and every line is its message's
    /// item, which a key reaching it mounts.
    #[test]
    fn the_regions_read_top_to_bottom_each_line_with_its_message() {
        let agent = AgentId::from_counter(1, &AgentIdDomain(0)).unwrap();
        let note = NoteId(uuid::Uuid::from_u128(7));
        let mut middle = message("b", "two");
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
        let shown = [message("a", "one"), middle, message("c", "three")].map(Rc::new);
        let regions = Regions::of(&shown, |message| match message.key.as_str() {
            "a" => vec![Reply {
                note,
                when: "now".to_owned(),
                body: "mine".to_owned(),
            }],
            _ => Vec::new(),
        });
        let read: Vec<(&str, usize)> = regions
            .regions
            .iter()
            .map(|region| (region.key.as_str(), region.item))
            .collect();
        let (earlier, tangent, reply) = (
            flashes::earlier_region(agent),
            tangent_region("b"),
            reply_region(note),
        );
        assert_eq!(
            read,
            [
                ("c", 0),
                ("b", 1),
                (earlier.as_str(), 1),
                (tangent.as_str(), 1),
                ("a", 2),
                (reply.as_str(), 2),
            ]
        );
        assert_eq!(&*regions.items, ["c", "b", "a"]);
        assert_eq!(regions.index[&tangent], 3);
        assert_eq!(
            regions.regions[5].words,
            Words::Line("🔒 you · now\nmine".to_owned())
        );
        assert_eq!(
            regions.regions[2].words,
            Words::Line("+2 earlier".to_owned())
        );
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
        let regions = Regions::of(&shown, |_| Vec::new());
        // Top to bottom: newest first. Each has the row under it.
        let rows: Vec<f64> = (0..4).map(|at| regions.estimate(at) / ROW).collect();
        // 200 letters wrap to 3 rows of 80.
        assert_eq!(
            rows,
            [
                1.0 + 1.0 + 2.0,
                COLUMNS_AT_MOST / ROW + 1.0,
                3.0 + 1.0,
                2.0 + 1.0
            ]
        );
    }
}

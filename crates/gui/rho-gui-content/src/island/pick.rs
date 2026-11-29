//! Picking an island's targets by keys, as rho-browser's hints do: every
//! target in view gets a label, typing a label picks its target, and any
//! other key ends picking. The screen that shows islands starts picking
//! and hands it its keys; the [`Island`](super::Island) component draws
//! the labels over its own targets.

use std::rc::Rc;

use dioxus_native::prelude::*;

use super::{IslandHandle, TargetRect};
use crate::hints::{HINT_CHARS, hint_labels};

/// The islands of one screen and the picking among them. Cheap to copy.
#[derive(Clone, Copy, PartialEq)]
pub struct IslandPicker {
    islands: Signal<Vec<IslandHandle>>,
    picking: Signal<Picking>,
}

#[derive(Clone, PartialEq, Default)]
enum Picking {
    #[default]
    Off,
    /// The labels are being worked out; keys typed meanwhile wait.
    Labelling {
        typed: String,
    },
    Labelled {
        labels: Vec<Label>,
        typed: String,
    },
}

/// One target's label.
#[derive(Clone, PartialEq)]
struct Label {
    island: IslandHandle,
    index: usize,
    rect: TargetRect,
    text: String,
}

/// A label as an island draws it: where, what is typed of it, and the
/// rest.
#[derive(Clone, PartialEq)]
pub struct ShownLabel {
    pub rect: TargetRect,
    pub typed: String,
    pub rest: String,
}

/// Gives the islands under the calling component one picker.
pub fn use_island_picker() -> IslandPicker {
    use_context_provider(|| IslandPicker {
        islands: Signal::new(Vec::new()),
        picking: Signal::new(Picking::Off),
    })
}

impl IslandPicker {
    pub(super) fn add(&self, island: IslandHandle) {
        let mut islands = self.islands;
        islands.write().push(island);
    }

    pub(super) fn remove(&self, island: IslandHandle) {
        let mut islands = self.islands;
        islands.write().retain(|kept| *kept != island);
        let mut picking = self.picking;
        let gone = matches!(
            &*picking.peek(),
            Picking::Labelled { labels, .. } if labels.iter().any(|label| label.island == island)
        );
        if gone {
            picking.set(Picking::Off);
        }
    }

    /// Whether any island here has a target, in view or not.
    pub fn any(&self) -> bool {
        self.islands
            .peek()
            .iter()
            .any(|island| !island.targets().is_empty())
    }

    /// Labels every target that shows inside `view` (the element the
    /// islands scroll in) and waits for a label. Keys typed before the
    /// labels show are kept for them.
    pub fn start(&self, view: Rc<MountedData>) {
        let mut picking = self.picking;
        picking.set(Picking::Labelling {
            typed: String::new(),
        });
        let islands = self.islands.peek().clone();
        let picker = *self;
        spawn(async move {
            let Ok(view) = view.get_client_rect().await else {
                picking.set(Picking::Off);
                return;
            };
            let mut found = Vec::new();
            for island in islands {
                let Some(at) = island.client_rect().await else {
                    continue;
                };
                for (index, rect) in island.targets().iter().map(|t| t.rect).enumerate() {
                    let top = at.origin.y + f64::from(rect.y);
                    let bottom = top + f64::from(rect.height);
                    if bottom > view.origin.y && top < view.origin.y + view.size.height {
                        found.push((island, index, rect));
                    }
                }
            }
            let weights: Vec<f64> = found
                .iter()
                .map(|(_, _, rect)| f64::from(rect.width * rect.height))
                .collect();
            let labels = found
                .into_iter()
                .zip(hint_labels(&weights))
                .map(|((island, index, rect), text)| Label {
                    island,
                    index,
                    rect,
                    text,
                })
                .collect::<Vec<_>>();
            let typed = match &*picking.peek() {
                Picking::Labelling { typed } => typed.clone(),
                // Ended while the labels were worked out.
                _ => return,
            };
            picker.narrow(labels, typed);
        });
    }

    /// Whether labels show or are on their way.
    pub fn picking(&self) -> bool {
        !matches!(*self.picking.read(), Picking::Off)
    }

    /// A key while picking. A label's letter narrows the labels to those
    /// it starts, and picks the target once a whole label is typed; any
    /// other key ends picking. Returns whether the key was picking's:
    /// every key is, while picking.
    pub fn key(&self, key: &KeyboardData) -> bool {
        let mut picking = self.picking;
        let plain = !key
            .modifiers()
            .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META);
        let letter = match key.key() {
            Key::Character(text) if plain => {
                let lower = text.to_lowercase();
                let mut chars = lower.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if HINT_CHARS.contains(c) => Some(c),
                    _ => None,
                }
            }
            _ => None,
        };
        let current = picking.peek().clone();
        match (current, letter) {
            (Picking::Off, _) => false,
            (Picking::Labelling { mut typed }, Some(letter)) => {
                typed.push(letter);
                picking.set(Picking::Labelling { typed });
                true
            }
            (Picking::Labelled { labels, mut typed }, Some(letter)) => {
                typed.push(letter);
                self.narrow(labels, typed);
                true
            }
            (_, None) => {
                picking.set(Picking::Off);
                true
            }
        }
    }

    /// Keeps the labels `typed` starts; picks the one it spells out, and
    /// ends picking when none is left.
    fn narrow(&self, labels: Vec<Label>, typed: String) {
        let mut picking = self.picking;
        match narrowed(labels, &typed, |label| &label.text) {
            Narrowed::Picked(label) => {
                picking.set(Picking::Off);
                label.island.activate(label.index);
            }
            Narrowed::Left(labels) => picking.set(Picking::Labelled { labels, typed }),
            Narrowed::Gone => picking.set(Picking::Off),
        }
    }

    /// The labels over `island`'s targets. Reading it follows picking.
    pub(super) fn labels_on(&self, island: IslandHandle) -> Vec<ShownLabel> {
        match &*self.picking.read() {
            Picking::Labelled { labels, typed } => labels
                .iter()
                .filter(|label| label.island == island)
                .map(|label| ShownLabel {
                    rect: label.rect,
                    typed: typed.clone(),
                    rest: label.text[typed.len()..].to_owned(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

enum Narrowed<L> {
    /// `typed` spells out this label.
    Picked(L),
    /// The labels `typed` starts, still to be typed out.
    Left(Vec<L>),
    /// No label starts with `typed`.
    Gone,
}

fn narrowed<L>(labels: Vec<L>, typed: &str, text: impl Fn(&L) -> &str) -> Narrowed<L> {
    let mut left: Vec<L> = labels
        .into_iter()
        .filter(|label| text(label).starts_with(typed))
        .collect();
    if let Some(at) = left.iter().position(|label| text(label) == typed) {
        return Narrowed::Picked(left.swap_remove(at));
    }
    if left.is_empty() {
        Narrowed::Gone
    } else {
        Narrowed::Left(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn narrow(labels: &[&'static str], typed: &str) -> Result<&'static str, Vec<&'static str>> {
        match narrowed(labels.to_vec(), typed, |label| label) {
            Narrowed::Picked(label) => Ok(label),
            Narrowed::Left(left) => Err(left),
            Narrowed::Gone => Err(Vec::new()),
        }
    }

    #[test]
    fn typing_narrows_to_the_labels_it_starts_and_picks_the_one_it_spells() {
        let labels = ["f", "jf", "jj", "d"];
        assert_eq!(narrow(&labels, "j"), Err(vec!["jf", "jj"]));
        assert_eq!(narrow(&labels, "jj"), Ok("jj"));
        // A one-key label is picked at once, not kept for longer ones.
        assert_eq!(narrow(&labels, "f"), Ok("f"));
        assert_eq!(narrow(&labels, "k"), Err(vec![]));
        assert_eq!(narrow(&labels, "jk"), Err(vec![]));
    }
}

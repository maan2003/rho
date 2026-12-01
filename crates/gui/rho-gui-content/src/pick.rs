//! Picking by keys what a screen shows (`f`), as rho-browser's hints do:
//! every target in view gets a label of home-row letters, a bigger target
//! a shorter one, typing a label picks its target, and any other key ends
//! picking. A target is a link or an element the screen marked
//! ([`PICK`]) in the screen's own page, or a control in one of its
//! islands. The screen starts picking and hands it its keys; an
//! [`Island`](crate::Island) draws the labels over its own targets, and
//! the screen those over its page ([`Picker::page_labels`]).

use std::rc::Rc;

use blitz_dom::{BaseDocument, LocalName, NodeId, local_name};
use dioxus_native::NodeHandle;
use dioxus_native::prelude::*;

use crate::hints::{HINT_CHARS, hint_labels};
use crate::island::{IslandHandle, TargetRect};

/// The attribute that marks an element of a screen's page as a target to
/// pick, its value saying what it is: a thread marks its folded quotes,
/// `+2 earlier` lines and tangent lines.
pub const PICK: &str = "data-pick";

/// What a label picks in the screen's own page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PagePick {
    /// A link, by its `href`.
    Link(String),
    /// An element marked [`PICK`], by the attribute's value.
    Marked(String),
}

/// The targets of one screen and the picking among them. Cheap to copy.
#[derive(Clone, Copy, PartialEq)]
pub struct Picker {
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

/// What a label picks.
#[derive(Clone, PartialEq)]
enum Target {
    /// An island's target, by its place among the island's.
    Island { island: IslandHandle, index: usize },
    /// A target in the page, which the screen acts on.
    Page {
        pick: PagePick,
        then: Callback<PagePick>,
    },
}

/// One target's label.
#[derive(Clone, PartialEq)]
struct Label {
    target: Target,
    /// Where the target is: in its island's element, or for one in the
    /// page, in the window.
    rect: TargetRect,
    text: String,
}

/// A label as it is drawn: where, what is typed of it, and the rest.
#[derive(Clone, PartialEq)]
pub struct ShownLabel {
    pub rect: TargetRect,
    pub typed: String,
    pub rest: String,
}

/// Gives the screen calling it, and the islands under it, one picker.
pub fn use_picker() -> Picker {
    use_context_provider(|| Picker {
        islands: Signal::new(Vec::new()),
        picking: Signal::new(Picking::Off),
    })
}

impl Picker {
    pub(crate) fn add(&self, island: IslandHandle) {
        let mut islands = self.islands;
        islands.write().push(island);
    }

    pub(crate) fn remove(&self, island: IslandHandle) {
        let mut islands = self.islands;
        islands.write().retain(|kept| *kept != island);
        let mut picking = self.picking;
        let gone = matches!(
            &*picking.peek(),
            Picking::Labelled { labels, .. } if labels.iter().any(|label| matches!(
                label.target,
                Target::Island { island: labelled, .. } if labelled == island
            ))
        );
        if gone {
            picking.set(Picking::Off);
        }
    }

    /// Labels every target that shows inside `view` (the element the page
    /// scrolls in, the islands with it) and waits for a label; `then`
    /// takes what is picked in the page. Keys typed before the labels
    /// show are kept for them.
    pub fn start(&self, view: Rc<MountedData>, then: Callback<PagePick>) {
        let mut picking = self.picking;
        picking.set(Picking::Labelling {
            typed: String::new(),
        });
        let islands = self.islands.peek().clone();
        let picker = *self;
        spawn(async move {
            let Ok(shown) = view.get_client_rect().await else {
                picking.set(Picking::Off);
                return;
            };
            let in_view = |rect: &TargetRect| {
                let (left, top) = (f64::from(rect.x), f64::from(rect.y));
                let (right, bottom) = (left + f64::from(rect.width), top + f64::from(rect.height));
                bottom > shown.origin.y
                    && top < shown.origin.y + shown.size.height
                    && right > shown.origin.x
                    && left < shown.origin.x + shown.size.width
            };
            // The page's own, read once the key that started picking is
            // dispatched and the document is free.
            let mut found: Vec<(Target, TargetRect)> = view
                .downcast::<NodeHandle>()
                .and_then(|handle| {
                    let doc = handle.try_doc()?;
                    Some(page_targets(&doc, handle.node_id()))
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, rect)| in_view(rect))
                // Drawn over the view, from its corner.
                .map(|(pick, rect)| {
                    let rect = TargetRect {
                        x: rect.x - shown.origin.x as f32,
                        y: rect.y - shown.origin.y as f32,
                        ..rect
                    };
                    (Target::Page { pick, then }, rect)
                })
                .collect();
            for island in islands {
                let Some(at) = island.client_rect().await else {
                    continue;
                };
                for (index, rect) in island.targets().iter().map(|t| t.rect).enumerate() {
                    let placed = TargetRect {
                        x: at.origin.x as f32 + rect.x,
                        y: at.origin.y as f32 + rect.y,
                        ..rect
                    };
                    if in_view(&placed) {
                        found.push((Target::Island { island, index }, rect));
                    }
                }
            }
            let labels = labelled(found)
                .into_iter()
                .map(|((target, rect), text)| Label { target, rect, text })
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
                match label.target {
                    Target::Island { island, index } => island.activate(index),
                    Target::Page { pick, then } => then.call(pick),
                }
            }
            Narrowed::Left(labels) => picking.set(Picking::Labelled { labels, typed }),
            Narrowed::Gone => picking.set(Picking::Off),
        }
    }

    /// The labels over `island`'s targets. Reading it follows picking.
    pub(crate) fn labels_on(&self, island: IslandHandle) -> Vec<ShownLabel> {
        self.shown(|target| matches!(target, Target::Island { island: on, .. } if *on == island))
    }

    /// The labels over the targets in the screen's page, where they are
    /// from the corner of the view picking started in, which the screen
    /// draws them over. Reading it follows picking.
    pub fn page_labels(&self) -> Vec<ShownLabel> {
        self.shown(|target| matches!(target, Target::Page { .. }))
    }

    fn shown(&self, over: impl Fn(&Target) -> bool) -> Vec<ShownLabel> {
        match &*self.picking.read() {
            Picking::Labelled { labels, typed } => labels
                .iter()
                .filter(|label| over(&label.target))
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

/// Every target in the page under `root`, in document order: each link,
/// by its `href`, and each element marked [`PICK`], with where it is in
/// the window. One with no box, folded away or hidden, is none.
pub fn page_targets(doc: &BaseDocument, root: NodeId) -> Vec<(PagePick, TargetRect)> {
    let pick = LocalName::from(PICK);
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        stack.extend(node.children.iter().rev().copied());
        let target = match node.element_data() {
            Some(element) if element.name.local == local_name!("a") => element
                .attr(local_name!("href"))
                .map(|href| PagePick::Link(href.to_owned())),
            Some(element) => element
                .attr(pick.clone())
                .map(|marked| PagePick::Marked(marked.to_owned())),
            None => None,
        };
        let Some(target) = target else {
            continue;
        };
        if let Some(bounds) = doc.get_client_bounding_rect(id)
            && bounds.width > 0.0
            && bounds.height > 0.0
        {
            found.push((
                target,
                TargetRect {
                    x: bounds.x as f32,
                    y: bounds.y as f32,
                    width: bounds.width as f32,
                    height: bounds.height as f32,
                },
            ));
        }
    }
    found
}

/// Each target with its label: a bigger target, by its area, gets a
/// label no longer than a smaller one's.
fn labelled<T>(found: Vec<(T, TargetRect)>) -> Vec<((T, TargetRect), String)> {
    let weights: Vec<f64> = found
        .iter()
        .map(|(_, rect)| f64::from(rect.width * rect.height))
        .collect();
    found.into_iter().zip(hint_labels(&weights)).collect()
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

    /// The page's targets are its links and what is marked to pick, in
    /// the page's order, but none hidden; with more targets than keys, the
    /// big folded quote gets one key and the small links two.
    #[test]
    fn the_bigger_target_gets_the_shorter_label() {
        use blitz_dom::{Document as _, DocumentConfig};
        use blitz_html::HtmlDocument;

        let links: String = (0..24)
            .map(|index| format!(r#"<a href="https://x/{index}">{index}</a> "#))
            .collect();
        let html = format!(
            r#"<html><body style="margin: 0"><div id="root">
                <p>{links}</p>
                <div {PICK}="quote-m1-0" style="width: 600px; height: 200px">quote</div>
                <div {PICK}="hidden" style="display: none">gone</div>
            </div></body></html>"#
        );
        let mut document = HtmlDocument::from_html(&html, DocumentConfig::default());
        let mut doc = document.inner_mut();
        doc.resolve(0.0);
        let root = doc.query_selector("#root").unwrap().unwrap();
        let found = page_targets(&doc, root);
        assert_eq!(
            found.len(),
            25,
            "the links and the quote, not the hidden one"
        );
        assert_eq!(found[0].0, PagePick::Link("https://x/0".to_owned()));
        let labels = labelled(found);
        let quote = labels
            .iter()
            .find(|((pick, _), _)| *pick == PagePick::Marked("quote-m1-0".to_owned()))
            .map(|(_, label)| label.clone())
            .unwrap();
        assert_eq!(quote.len(), 1, "the quote's label: {quote}");
        assert!(
            labels.iter().any(|(_, label)| label.len() == 2),
            "some link has two keys"
        );
    }
}

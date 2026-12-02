//! What the user is writing on this device and has not sent: the draft
//! at the top of each thread (`chat.Draft`), and the unsent threads,
//! fresh threads and forked tangents no host has yet (`chat.flow Start a
//! thread`). Both stay on the device they were written on, through a
//! restart ([`crate::cache`]); a `🔒` local thread's draft is kept the same
//! way and no path sends it to a host.

use std::ops::Range;
use std::sync::Arc;

use rho_agent_types::{ContentPart, EndpointId, UnixMs};
use rho_local::EntryId;

use crate::ThreadId;

/// A thread's unsent words, and the images pasted with them.
#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub text: String,
    /// The byte ranges of `text` the user pasted, which the editor tracks:
    /// a `:token` never acts inside one.
    pub pasted: Vec<Range<usize>>,
    /// The images pasted into it, in the order they were, which go with
    /// the words when they are sent.
    pub images: Vec<DraftImage>,
    /// When its words or images last changed on this device: a thread
    /// whose Draft holds words is a card from then, and done on it holds
    /// until they change again. The mailbox stamps it as it keeps a
    /// Draft whose words differ from those it held
    /// ([`crate::Mailbox::set_draft`]); what a caller hands it is not read.
    pub changed: UnixMs,
}

/// An image pasted into a draft, as the clipboard held it. Named by its
/// bytes' hash, which the disk keeps it by: the draft's words are written
/// on every letter typed, its images once.
#[derive(Clone)]
pub struct DraftImage {
    media_type: String,
    /// Shared, as the draft is copied on every letter typed.
    data: Arc<[u8]>,
    key: ImageKey,
}

/// The BLAKE3 hash of an image's bytes.
pub type ImageKey = [u8; 32];

impl DraftImage {
    /// `data`, encoded as the MIME type `media_type` says: `image/png`.
    pub fn new(media_type: String, data: Arc<[u8]>) -> Self {
        let key = *blake3::hash(&data).as_bytes();
        Self {
            media_type,
            data,
            key,
        }
    }

    pub fn media_type(&self) -> &str {
        &self.media_type
    }

    pub fn data(&self) -> &Arc<[u8]> {
        &self.data
    }

    /// The hash of its bytes, which names it.
    pub fn key(&self) -> ImageKey {
        self.key
    }
}

/// The same bytes of the same type, by their hash.
impl PartialEq for DraftImage {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.media_type == other.media_type
    }
}

impl Eq for DraftImage {}

impl std::fmt::Debug for DraftImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DraftImage")
            .field("media_type", &self.media_type)
            .field("bytes", &self.data.len())
            .finish()
    }
}

/// Two drafts are the same when they hold the same words, pasted where
/// they are, and the same images: when they were written is not what
/// they say.
impl PartialEq for Draft {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.pasted == other.pasted && self.images == other.images
    }
}

impl Eq for Draft {}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.images.is_empty()
    }

    /// Whether it holds anything the user would send: words other than
    /// spaces, or an image.
    pub fn holds_words(&self) -> bool {
        !self.text.trim().is_empty() || !self.images.is_empty()
    }

    /// This draft as kept after `held`: changed now when its words or
    /// images are not `held`'s, and when `held` was otherwise.
    pub(crate) fn kept_after(mut self, held: &Draft) -> Self {
        self.changed = match self.text == held.text && self.images == held.images {
            true => held.changed,
            false => UnixMs::now(),
        };
        self
    }

    /// What sending it says: `text`, the words as they go, then each
    /// image. A pasted image has no name: no Markdown in the words shows
    /// it.
    pub fn content(&self, text: String) -> Vec<ContentPart> {
        let words = (!text.is_empty()).then_some(ContentPart::Text { text });
        let images = self.images.iter().map(|image| ContentPart::Image {
            media_type: image.media_type.clone(),
            data: image.data.to_vec(),
            name: None,
        });
        words.into_iter().chain(images).collect()
    }

    /// This draft, and `then` on a line after it, its pasted ranges where
    /// they are now; either's words alone when the other's are empty.
    /// Its images, then `then`'s.
    pub fn then(mut self, mut then: Draft) -> Draft {
        let mut images = std::mem::take(&mut self.images);
        images.append(&mut then.images);
        let mut joined = if then.text.trim().is_empty() {
            self
        } else if self.text.trim().is_empty() {
            then
        } else {
            if !self.text.ends_with('\n') {
                self.text.push('\n');
            }
            let shift = self.text.len();
            self.text.push_str(&then.text);
            self.pasted.extend(
                then.pasted
                    .into_iter()
                    .map(|range| range.start + shift..range.end + shift),
            );
            self
        };
        joined.images = images;
        joined
    }
}

/// A `🔒` local thread's Draft: its words, and the entry they replace when
/// sent, while one was pulled into it to write again (`editing`). Kept
/// together, so a restart or closing the thread never turns an edit into
/// a new entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalDraft {
    pub draft: Draft,
    pub editing: Option<EntryId>,
}

impl LocalDraft {
    /// Nothing written and nothing being edited: a draft cleared while
    /// it edits an entry is not, as sending it deletes the entry.
    pub fn is_empty(&self) -> bool {
        self.draft.is_empty() && self.editing.is_none()
    }
}

/// A thread this device is writing that no host has yet: a fresh thread,
/// or a tangent forked under a message (`under`), named `unsent:<id>`
/// ([`crate::UnsentId`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsent {
    /// When it was opened, which orders it among the places.
    pub at: UnixMs,
    pub draft: Draft,
    /// The labels it was opened with as visible text, `:rho `, which do
    /// not make it any less empty ([`Self::is_empty`]).
    pub carried: String,
    /// The thread it was opened from: where a start goes when nothing in
    /// its words names a host.
    pub origin: Option<ThreadId>,
    /// The message a forked tangent hangs under; none for a fresh thread.
    pub under: Option<ThreadId>,
    pub state: UnsentState,
    /// Why its host refused it the last time it was sent, its words back
    /// in its Draft: the thread says so (`failed`) until it is sent again.
    pub refused: Option<String>,
    /// What the user writes once it is sent, before its host has it: the
    /// thread's draft, which becomes the host thread's draft then, or
    /// follows the words back should the host refuse them.
    pub reply: Draft,
}

/// Where an unsent thread is: being written, or sent and waiting for its
/// host to give it a thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnsentState {
    #[default]
    Writing,
    /// In the outbox to this host, under the thread's own id; the words
    /// stay as sent until the host has them.
    Sending(EndpointId),
}

impl UnsentState {
    /// What the thread's title row and its row in `Places` say of it:
    /// `unsent` while written, `queued` once sent until its host has it
    /// (`chat.flow Start a thread`).
    pub fn word(self) -> &'static str {
        match self {
            Self::Writing => "unsent",
            Self::Sending(_) => "queued",
        }
    }
}

impl Unsent {
    /// A thread opened now, its draft holding `carried`.
    pub fn new(carried: String, origin: Option<ThreadId>, under: Option<ThreadId>) -> Self {
        let at = UnixMs::now();
        Self {
            at,
            draft: Draft {
                text: carried.clone(),
                changed: at,
                ..Draft::default()
            },
            carried,
            origin,
            under,
            state: UnsentState::Writing,
            refused: None,
            reply: Draft::default(),
        }
    }

    /// What its Draft holds: its words while they are written, then what
    /// is written after them while they are on their way.
    pub fn writing(&self) -> &Draft {
        match self.state {
            UnsentState::Writing => &self.draft,
            UnsentState::Sending(_) => &self.reply,
        }
    }

    /// Whether the user wrote nothing in it: no words, or only the labels
    /// it was opened with, and no image. Such a thread goes when it is
    /// closed.
    pub fn is_empty(&self) -> bool {
        let text = self.draft.text.trim();
        self.draft.images.is_empty() && (text.is_empty() || text == self.carried.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unsent thread holding only what it was opened with, give or
    /// take spaces around it, is empty; a word more, or the carried label
    /// changed, is not.
    /// The words a refused start brings back come first, what was
    /// written after them on the next line, every pasted range still on
    /// what was pasted.
    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn a_draft_then_another_keeps_both_and_their_pastes() {
        let sent = Draft {
            text: ":rho fix it".into(),
            pasted: vec![5..8],
            images: Vec::new(),
            ..Draft::default()
        };
        let after = Draft {
            text: "and log it".into(),
            pasted: vec![4..7],
            images: Vec::new(),
            ..Draft::default()
        };
        let both = sent.clone().then(after.clone());
        assert_eq!(both.text, ":rho fix it\nand log it");
        assert_eq!(&both.text[both.pasted[0].clone()], "fix");
        assert_eq!(&both.text[both.pasted[1].clone()], "log");
        assert_eq!(sent.clone().then(Draft::default()), sent);
        assert_eq!(Draft::default().then(after.clone()), after);
    }

    /// Joined, two drafts keep every image, the first's before the
    /// second's, whichever's words are empty.
    #[test]
    fn a_draft_then_another_keeps_both_their_images() {
        let pictured = |text: &str, byte: u8| Draft {
            text: text.into(),
            images: vec![image("image/png", &[byte])],
            ..Draft::default()
        };
        for (first, second) in [("sent", "after"), ("sent", ""), ("", "after"), ("", "")] {
            let both = pictured(first, 1).then(pictured(second, 2));
            assert_eq!(
                both.images,
                [image("image/png", &[1]), image("image/png", &[2])],
                "{first:?} then {second:?}"
            );
        }
    }

    #[test]
    fn an_unsent_thread_holding_only_its_carried_labels_is_empty() {
        let mut unsent = Unsent::new(":rho ".into(), None, None);
        assert_eq!(unsent.draft.text, ":rho ");
        for (text, empty) in [
            ("", true),
            ("   ", true),
            (":rho", true),
            ("  :rho  \n", true),
            (":rho fix it", false),
            (":rhoo", false),
            (":tide", false),
            ("fix it", false),
        ] {
            unsent.draft.text = text.into();
            assert_eq!(unsent.is_empty(), empty, "{text:?}");
        }
        let mut blank = Unsent::new(String::new(), None, None);
        assert!(blank.is_empty());
        blank.draft.text = "x".into();
        assert!(!blank.is_empty());
        // An image pasted alone is something written.
        let mut pictured = Unsent::new(":rho ".into(), None, None);
        pictured.draft.images.push(image("image/png", &[1]));
        assert!(!pictured.is_empty());
    }

    fn image(media_type: &str, data: &[u8]) -> DraftImage {
        DraftImage::new(media_type.into(), data.into())
    }

    /// Sent, a draft says its words first and then its images in the
    /// order they were pasted, unnamed; an image sent alone says no
    /// empty words.
    #[test]
    fn a_draft_sends_its_words_then_its_images() {
        let mut draft = Draft::default();
        draft.images = vec![image("image/png", &[1, 2]), image("image/jpeg", &[3])];
        let sent = |media_type: &str, data: &[u8]| ContentPart::Image {
            media_type: media_type.into(),
            data: data.to_vec(),
            name: None,
        };
        assert_eq!(
            draft.content("look".into()),
            vec![
                ContentPart::Text {
                    text: "look".into()
                },
                sent("image/png", &[1, 2]),
                sent("image/jpeg", &[3]),
            ]
        );
        assert_eq!(
            draft.content(String::new()),
            vec![sent("image/png", &[1, 2]), sent("image/jpeg", &[3])]
        );
        assert!(!draft.is_empty());
    }
}

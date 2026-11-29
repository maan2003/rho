//! The images a message attached, drawn where its words show them.
//!
//! The window fetches nothing from the network or the device's files. A
//! message's image draws only from the bytes its host attached
//! (`ContentPart::Image`, prepared by the host), which
//! [`Images`] serves to the window's documents at `rho-image:` URLs.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};

const SCHEME: &str = "rho-image";

/// An image a message attached, as its words show it: the name its
/// Markdown gives it, and the URL [`Images`] serves its bytes at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    pub name: String,
    pub src: String,
}

impl Attached {
    /// The image `name`, served at the URL `key` makes. `key` names these
    /// bytes and no others for as long as the window runs: the document
    /// keeps what it decoded by URL.
    pub fn new(name: String, key: &str) -> Self {
        Self {
            name,
            src: format!("{SCHEME}:{key}"),
        }
    }
}

/// The window's net provider: the bytes of attached images, each handed
/// to the document once, by its URL ([`Attached::src`]). A request for
/// anything else fails. The document decodes what it is handed, on this
/// provider's thread, not the window's.
#[derive(Clone, Default)]
pub struct Images(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    decoder: OnceLock<Mutex<mpsc::Sender<Decode>>>,
}

#[derive(Default)]
struct State {
    /// Bytes offered and not yet fetched.
    waiting: HashMap<String, Bytes>,
    /// Every URL ever offered: the document fetches one at most once.
    offered: HashSet<String>,
}

type Decode = (Box<dyn NetHandler>, String, Bytes);

impl Images {
    /// Holds `data` for `image`'s first fetch. Offering a URL again
    /// copies nothing.
    pub fn offer(&self, image: &Attached, data: &[u8]) {
        let mut state = self.0.state.lock().expect("poison");
        if state.offered.insert(image.src.clone()) {
            state
                .waiting
                .insert(image.src.clone(), Bytes::copy_from_slice(data));
        }
    }

    fn decoder(&self) -> mpsc::Sender<Decode> {
        let decoder = self.0.decoder.get_or_init(|| {
            let (send, receive) = mpsc::channel::<Decode>();
            std::thread::Builder::new()
                .name("rho-images".into())
                .spawn(move || {
                    for (handler, url, bytes) in receive {
                        handler.bytes(url, bytes);
                    }
                })
                .expect("start the image decoder");
            Mutex::new(send)
        });
        decoder.lock().expect("poison").clone()
    }
}

impl NetProvider for Images {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.as_str().to_owned();
        let bytes = (request.url.scheme() == SCHEME)
            .then(|| self.0.state.lock().expect("poison").waiting.remove(&url))
            .flatten();
        match bytes {
            Some(bytes) => {
                if let Err(mpsc::SendError((handler, url, _))) =
                    self.decoder().send((handler, url, bytes))
                {
                    handler.error(url, "the image decoder stopped".into());
                }
            }
            None => handler.error(url, "rho-gui fetches only attached images".into()),
        }
    }
}

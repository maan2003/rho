//! The images a message shows, drawn where its words show them, and the
//! fonts its mocks load the same way.
//!
//! The window fetches nothing from the network or the device's files. A
//! message's image draws from the bytes its host attached
//! (`ContentPart::Image`, prepared by the host), or, in an agent's message
//! on a host, from a file that agent names, which that host reads as the
//! agent sees it and draws again as a PNG, or hands over as it is when it
//! is a font ([`ReadImage`]). [`Images`]
//! serves both to the window's documents at `rho-image:` URLs, and an
//! island's through [`MessageImages`]. It keeps what it served in memory,
//! the least recently used going first past [`HELD`] bytes, so a thread
//! opened again or an island started again draws without asking the host
//! again. Nothing of it is written to disk.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use rho_agent_types::{AgentId, ChatSeq, EndpointId, MessageId};
use url::Url;

const SCHEME: &str = "rho-image";

/// How many bytes of images the window keeps in memory.
pub const HELD: usize = 128 << 20;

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

/// An agent's message on a host, at one version: the paths its words name
/// are files as that agent sees them, on that host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AgentMessage {
    pub host: EndpointId,
    pub agent: AgentId,
    pub message: MessageId,
    pub version: ChatSeq,
}

/// A file an agent's message names as an image: `path` as written,
/// absolute or relative to the agent's working directory.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgentImage {
    pub message: AgentMessage,
    pub path: String,
}

impl AgentImage {
    /// The URL [`Images`] serves it at, which names it whole: each version
    /// of a message has its own.
    pub fn url(&self) -> String {
        let AgentMessage {
            host,
            agent,
            message,
            version,
        } = self.message;
        let path: String = url::form_urlencoded::byte_serialize(self.path.as_bytes()).collect();
        format!(
            "{SCHEME}:read/{host}/{}/{}/{}?path={path}",
            agent.encoded(),
            message.0.0,
            version.0
        )
    }

    /// The image `url` names, if it is one [`Self::url`] made.
    fn parse(url: &Url) -> Option<Self> {
        if url.scheme() != SCHEME {
            return None;
        }
        let mut parts = url.path().strip_prefix("read/")?.split('/');
        let host = parts.next()?.parse().ok()?;
        let agent = AgentId::from_encoded(parts.next()?).ok()?;
        let message = MessageId(ChatSeq(parts.next()?.parse().ok()?));
        let version = ChatSeq(parts.next()?.parse().ok()?);
        if parts.next().is_some() {
            return None;
        }
        let (_, path) = url.query_pairs().find(|(key, _)| key == "path")?;
        Some(Self {
            message: AgentMessage {
                host,
                agent,
                message,
                version,
            },
            path: path.into_owned(),
        })
    }
}

/// Whether `target`, as a message's words name an image, is a file's path
/// rather than an address (`https:`, `data:`, `blob:`, `rho-image:`).
pub fn is_path(target: &str) -> bool {
    !target.is_empty() && Url::parse(target).is_err()
}

/// What one message's words may draw as images: what it attached and,
/// for an agent's message on a host, the files that agent names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageImages {
    pub attached: Vec<Attached>,
    /// Set only for an agent's message on a host: no one else's words
    /// read a host's files.
    pub agent: Option<AgentMessage>,
}

impl MessageImages {
    /// The URL the image the words name `target` draws from: the attached
    /// image of that exact name, else, in an agent's message, the file at
    /// that path. `None` for one that draws nothing, which shows as a
    /// link.
    pub fn src(&self, target: &str) -> Option<String> {
        if let Some(image) = self.attached.iter().find(|image| image.name == target) {
            return Some(image.src.clone());
        }
        let message = self.agent?;
        is_path(target).then(|| {
            AgentImage {
                message,
                path: target.to_owned(),
            }
            .url()
        })
    }

    /// Serves an island the image at `path`, as its document resolved it
    /// (`/tmp/a.png`, or `out/a.png` relative to the agent's working
    /// directory): the attached image that names the same file if
    /// [`Images`] still holds it, else the file read on the host.
    pub(crate) fn fetch(
        &self,
        images: &Images,
        path: &str,
        url: String,
        handler: Box<dyn NetHandler>,
    ) {
        let attached = self
            .attached
            .iter()
            .find(|image| is_path(&image.name) && lexical(&image.name) == lexical(path))
            .map(|image| image.src.as_str());
        let read = self.agent.map(|message| AgentImage {
            message,
            path: path.to_owned(),
        });
        images.fetch_image(attached, read, url, handler);
    }
}

/// `path` with its `.` and `..` steps taken, as a file's path compares.
fn lexical(path: &str) -> String {
    let mut steps: Vec<&str> = Vec::new();
    for step in path.split('/') {
        match step {
            "" | "." => {}
            ".." if steps.last().is_some_and(|last| *last != "..") => {
                steps.pop();
            }
            ".." if path.starts_with('/') => {}
            step => steps.push(step),
        }
    }
    let joined = steps.join("/");
    match path.starts_with('/') {
        true => format!("/{joined}"),
        false => joined,
    }
}

/// Reads an [`AgentImage`] on its message's host. The window's chat
/// provides one; until it does, no file is read.
pub trait ReadImage: Send + Sync + 'static {
    /// Reads `image`, then calls `done`, on any thread, with its bytes as
    /// a PNG or why it could not.
    fn read(&self, image: AgentImage, done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>);
}

/// The window's net provider: the images messages show, from memory, or
/// read once on the host however many documents ask at once. A request
/// for anything else fails. The document decodes what it is handed, on
/// this provider's thread, not the window's.
#[derive(Clone)]
pub struct Images(Arc<Shared>);

impl Default for Images {
    fn default() -> Self {
        Self::holding(HELD)
    }
}

struct Shared {
    state: Mutex<State>,
    decoder: OnceLock<Mutex<mpsc::Sender<Decode>>>,
    reader: OnceLock<Box<dyn ReadImage>>,
    /// How many bytes [`State::held`] may hold.
    budget: usize,
}

#[derive(Default)]
struct State {
    /// The bytes served, by URL.
    held: HashMap<String, Held>,
    /// What `held` holds, in bytes.
    bytes: usize,
    /// Counts uses, to find the least recent.
    clock: u64,
    /// Files being read on a host, by URL, and who waits for each.
    reading: HashMap<String, Vec<Waiting>>,
}

struct Held {
    bytes: Bytes,
    used: u64,
}

/// A document waiting for an image, and the URL it asked for it by.
type Waiting = (Box<dyn NetHandler>, String);

type Decode = (Box<dyn NetHandler>, String, Bytes);

impl State {
    fn take(&mut self, key: &str) -> Option<Bytes> {
        self.clock += 1;
        let held = self.held.get_mut(key)?;
        held.used = self.clock;
        Some(held.bytes.clone())
    }

    /// Holds `bytes` as `key`'s, letting the least recently used go to
    /// stay within `budget`. Bytes larger than all of it are not held.
    fn hold(&mut self, key: String, bytes: Bytes, budget: usize) {
        if bytes.len() > budget || self.held.contains_key(&key) {
            return;
        }
        while self.bytes + bytes.len() > budget {
            let Some(oldest) = self
                .held
                .iter()
                .min_by_key(|(_, held)| held.used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            let gone = self.held.remove(&oldest).expect("just found");
            self.bytes -= gone.bytes.len();
        }
        self.clock += 1;
        self.bytes += bytes.len();
        self.held.insert(
            key,
            Held {
                bytes,
                used: self.clock,
            },
        );
    }
}

impl Images {
    /// A provider that keeps up to `budget` bytes of images.
    pub fn holding(budget: usize) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::default(),
            decoder: OnceLock::new(),
            reader: OnceLock::new(),
            budget,
        }))
    }

    /// Reads agents' files with `reader` from now on. The window sets one
    /// once.
    pub fn read_with(&self, reader: impl ReadImage) {
        if self.0.reader.set(Box::new(reader)).is_err() {
            panic!("the window's images are read by one reader");
        }
    }

    /// Holds `data` as `image`'s bytes. Offering an image held already
    /// copies nothing.
    pub fn offer(&self, image: &Attached, data: &[u8]) {
        let mut state = self.0.state.lock().expect("poison");
        if state.take(&image.src).is_none() {
            state.hold(
                image.src.clone(),
                Bytes::copy_from_slice(data),
                self.0.budget,
            );
        }
    }

    /// Serves `handler`, which asked for `url`: the bytes held for
    /// `attached`, else those held for `read` or read now on its host.
    fn fetch_image(
        &self,
        attached: Option<&str>,
        read: Option<AgentImage>,
        url: String,
        handler: Box<dyn NetHandler>,
    ) {
        let mut state = self.0.state.lock().expect("poison");
        if let Some(bytes) = attached.and_then(|key| state.take(key)) {
            drop(state);
            return self.decode(handler, url, bytes);
        }
        let Some(read) = read else {
            drop(state);
            return handler.error(url, "rho-gui fetches only the images messages show".into());
        };
        let key = read.url();
        if let Some(bytes) = state.take(&key) {
            drop(state);
            return self.decode(handler, url, bytes);
        }
        if let Some(waiting) = state.reading.get_mut(&key) {
            return waiting.push((handler, url));
        }
        let Some(reader) = self.0.reader.get() else {
            drop(state);
            return handler.error(url, "this window reads no host's files".into());
        };
        state.reading.insert(key.clone(), vec![(handler, url)]);
        drop(state);
        let images = self.clone();
        reader.read(
            read,
            Box::new(move |read| images.read(key, read.map(Bytes::from))),
        );
    }

    /// What reading `key` on its host came to, for everyone waiting.
    fn read(&self, key: String, read: Result<Bytes, String>) {
        let waiting = {
            let mut state = self.0.state.lock().expect("poison");
            if let Ok(bytes) = &read {
                state.hold(key.clone(), bytes.clone(), self.0.budget);
            }
            state.reading.remove(&key).unwrap_or_default()
        };
        for (handler, url) in waiting {
            match &read {
                Ok(bytes) => self.decode(handler, url, bytes.clone()),
                Err(error) => handler.error(url, error.clone()),
            }
        }
    }

    fn decode(&self, handler: Box<dyn NetHandler>, url: String, bytes: Bytes) {
        if let Err(mpsc::SendError((handler, url, _))) = self.decoder().send((handler, url, bytes))
        {
            handler.error(url, "the image decoder stopped".into());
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
        if request.url.scheme() != SCHEME {
            return handler.error(url, "rho-gui fetches only the images messages show".into());
        }
        match AgentImage::parse(&request.url) {
            Some(read) => self.fetch_image(None, Some(read), url, handler),
            None => self.fetch_image(Some(&url.clone()), None, url, handler),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    type Done = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

    /// A host that answers each read when the test says, counting them.
    #[derive(Clone, Default)]
    struct Host {
        reads: Arc<Mutex<Vec<(AgentImage, Done)>>>,
        count: Arc<AtomicUsize>,
    }

    impl ReadImage for Host {
        fn read(&self, image: AgentImage, done: Done) {
            self.count.fetch_add(1, Ordering::SeqCst);
            self.reads.lock().unwrap().push((image, done));
        }
    }

    impl Host {
        fn answer_all(&self, answer: impl Fn(&AgentImage) -> Result<Vec<u8>, String>) {
            let reads: Vec<_> = self.reads.lock().unwrap().drain(..).collect();
            for (image, done) in reads {
                done(answer(&image));
            }
        }
    }

    /// A document's handler: what it was handed arrives on the channel.
    struct Got(mpsc::Sender<(String, Result<Vec<u8>, String>)>);

    impl NetHandler for Got {
        fn bytes(self: Box<Self>, url: String, bytes: Bytes) {
            let _ = self.0.send((url, Ok(bytes.to_vec())));
        }

        fn error(self: Box<Self>, url: String, error: String) {
            let _ = self.0.send((url, Err(error)));
        }
    }

    fn got() -> (Box<Got>, mpsc::Receiver<(String, Result<Vec<u8>, String>)>) {
        let (send, receive) = mpsc::channel();
        (Box::new(Got(send)), receive)
    }

    fn answer(
        receive: &mpsc::Receiver<(String, Result<Vec<u8>, String>)>,
    ) -> (String, Result<Vec<u8>, String>) {
        receive
            .recv_timeout(Duration::from_secs(5))
            .expect("the document is answered")
    }

    fn message(message: u64, version: u64) -> AgentMessage {
        AgentMessage {
            host: EndpointId([7; 32]),
            agent: AgentId::from_counter(3, &rho_agent_types::AgentIdDomain(1)).unwrap(),
            message: MessageId(ChatSeq(message)),
            version: ChatSeq(version),
        }
    }

    fn image(at: AgentMessage, path: &str) -> AgentImage {
        AgentImage {
            message: at,
            path: path.to_owned(),
        }
    }

    fn images_reading() -> (Images, Host) {
        let images = Images::default();
        let host = Host::default();
        images.read_with(host.clone());
        (images, host)
    }

    /// The main document asks by the URL the words made.
    fn fetch(images: &Images, url: &str) -> mpsc::Receiver<(String, Result<Vec<u8>, String>)> {
        let (handler, receive) = got();
        images.fetch(0, Request::get(Url::parse(url).unwrap()), handler);
        receive
    }

    #[test]
    fn a_file_read_once_is_served_again_from_memory() {
        let (images, host) = images_reading();
        let url = image(message(5, 2), "/tmp/a.png").url();
        let first = fetch(&images, &url);
        host.answer_all(|_| Ok(b"png".to_vec()));
        assert_eq!(answer(&first), (url.clone(), Ok(b"png".to_vec())));
        // The thread opened again, or the island started again.
        let again = fetch(&images, &url);
        assert_eq!(answer(&again), (url, Ok(b"png".to_vec())));
        assert_eq!(host.count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn documents_asking_at_once_share_one_read() {
        let (images, host) = images_reading();
        let url = image(message(5, 2), "out/a.png").url();
        let first = fetch(&images, &url);
        let second = fetch(&images, &url);
        assert_eq!(host.count.load(Ordering::SeqCst), 1);
        host.answer_all(|image| {
            assert_eq!(image.path, "out/a.png");
            Ok(b"png".to_vec())
        });
        assert_eq!(answer(&first).1, Ok(b"png".to_vec()));
        assert_eq!(answer(&second).1, Ok(b"png".to_vec()));
    }

    /// The same path in another message, or another version of the same
    /// message, is another file: the agent may have written it again.
    #[test]
    fn each_message_and_version_reads_its_own() {
        let (images, host) = images_reading();
        let urls = [
            image(message(5, 2), "a.png").url(),
            image(message(6, 2), "a.png").url(),
            image(message(5, 3), "a.png").url(),
        ];
        let asked: Vec<_> = urls.iter().map(|url| fetch(&images, url)).collect();
        assert_eq!(host.count.load(Ordering::SeqCst), 3);
        host.answer_all(|image| {
            Ok(format!("{}/{}", image.message.message.0.0, image.message.version.0).into_bytes())
        });
        let got: Vec<_> = asked
            .iter()
            .map(|receive| answer(receive).1.unwrap())
            .collect();
        assert_eq!(got, [b"5/2".to_vec(), b"6/2".to_vec(), b"5/3".to_vec()]);
    }

    /// A read that failed, the host away, is asked again next time.
    #[test]
    fn a_failed_read_is_not_kept() {
        let (images, host) = images_reading();
        let url = image(message(5, 2), "a.png").url();
        let first = fetch(&images, &url);
        host.answer_all(|_| Err("lab away".into()));
        assert_eq!(answer(&first).1, Err("lab away".into()));
        let again = fetch(&images, &url);
        host.answer_all(|_| Ok(b"png".to_vec()));
        assert_eq!(answer(&again).1, Ok(b"png".to_vec()));
        assert_eq!(host.count.load(Ordering::SeqCst), 2);
    }

    /// An attached image is served each time a document asks, not once:
    /// an island started again asks again.
    #[test]
    fn an_attached_image_is_served_to_every_document_that_asks() {
        let (images, host) = images_reading();
        let attached = Attached::new("out/chart.png".into(), "h/5/2/0");
        images.offer(&attached, b"attached");
        for _ in 0..2 {
            assert_eq!(
                answer(&fetch(&images, &attached.src)).1,
                Ok(b"attached".to_vec())
            );
        }
        // An island names the same file by another spelling of its path.
        let shows = MessageImages {
            attached: vec![attached],
            agent: Some(message(5, 2)),
        };
        for _ in 0..2 {
            let (handler, receive) = got();
            shows.fetch(
                &images,
                "./out/x/../chart.png",
                "rho-island:///x".into(),
                handler,
            );
            assert_eq!(
                answer(&receive),
                ("rho-island:///x".into(), Ok(b"attached".to_vec()))
            );
        }
        assert_eq!(host.count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_least_recently_used_goes_past_the_budget() {
        let images = Images::holding(10);
        let [a, b, c] = ["a", "b", "c"].map(|key| Attached::new(key.into(), key));
        images.offer(&a, b"aaaa");
        images.offer(&b, b"bbbb");
        // `a` is drawn again, so `b` is the least recently used.
        assert!(answer(&fetch(&images, &a.src)).1.is_ok());
        images.offer(&c, b"cccc");
        assert!(answer(&fetch(&images, &a.src)).1.is_ok());
        assert!(answer(&fetch(&images, &b.src)).1.is_err());
        assert!(answer(&fetch(&images, &c.src)).1.is_ok());
        let state = images.0.state.lock().unwrap();
        assert_eq!(state.bytes, 8);
        // Bigger than the whole budget: served, never held.
        drop(state);
        let big = Attached::new("big".into(), "big");
        images.offer(&big, &[0; 11]);
        assert!(answer(&fetch(&images, &a.src)).1.is_ok());
        assert_eq!(images.0.state.lock().unwrap().bytes, 8);
    }

    /// Only an agent's message on a host reads files, and only by path.
    #[test]
    fn only_an_agents_message_names_files_and_only_by_path() {
        let theirs = MessageImages {
            attached: vec![Attached::new("shown.png".into(), "h/5/2/0")],
            agent: None,
        };
        assert_eq!(
            theirs.src("shown.png").as_deref(),
            Some("rho-image:h/5/2/0")
        );
        assert_eq!(theirs.src("/tmp/a.png"), None);
        let agents = MessageImages {
            agent: Some(message(5, 2)),
            ..theirs
        };
        for path in ["/tmp/a.png", "out/a.png", "../a b?#.png", "/src/rho/x.png"] {
            let src = agents.src(path).expect(path);
            let parsed = AgentImage::parse(&Url::parse(&src).unwrap()).expect(&src);
            assert_eq!(parsed, image(message(5, 2), path));
        }
        for address in [
            "https://rho.example/a.png",
            "http://rho.example/a.png",
            "data:image/png;base64,iVBORw0KGgo=",
            "blob:https://rho.example/1",
            "rho-image:read/x",
            "file:///etc/passwd",
            "",
        ] {
            assert_eq!(agents.src(address), None, "{address}");
        }
    }

    #[test]
    fn a_path_compares_without_its_dots() {
        assert_eq!(lexical("./out/x/../a.png"), "out/a.png");
        assert_eq!(lexical("/tmp//./a.png"), "/tmp/a.png");
        assert_eq!(lexical("/../a.png"), "/a.png");
        assert_eq!(lexical("../a.png"), "../a.png");
    }
}

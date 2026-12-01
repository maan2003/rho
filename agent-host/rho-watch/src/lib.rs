//! The workset process's filesystem watches over repositories: one kernel
//! inotify instance shared by everything that caches something derived from
//! files, e.g. dev shells and the environments activated from them.
//!
//! A [`Subscription`] covers a set of paths and becomes stale when any of
//! them may have changed. Checking it drains the kernel's queue first, so a
//! change made before the check is always seen; a thread drains the queue
//! meanwhile so that it never overflows while nobody checks. Staleness is
//! conservative: an overflowing queue, or a watched directory going away,
//! makes every affected subscription stale.
//!
//! The kernel counts inotify instances and watches against the user, and
//! every workset process holds one instance. When it has none or no watch
//! left to give, the watches are polled instead ([`Snapshot`]): each check
//! stats every path again. Polling sees every change but one: a write that
//! keeps a file's size within one tick of the filesystem's clock of when
//! the subscription was made.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rustix::fs::inotify::{self, ReadFlags, WatchFlags};

/// Paths one subscription may cover, symlink targets included.
pub const MAX_PATHS: usize = 4096;

/// Symlinks followed from one path.
const MAX_LINKS: usize = 64;

/// A process's watches. Cloning shares them.
#[derive(Clone)]
pub struct Watcher(Mode);

#[derive(Clone)]
enum Mode {
    Kernel(Arc<Inner>),
    /// The kernel gave no inotify instance: every subscription polls.
    Polled,
}

struct Inner {
    fd: OwnedFd,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next: u64,
    /// For each kernel watch, what each subscription wants from it.
    watches: HashMap<i32, HashMap<u64, Interest>>,
    subscriptions: HashMap<u64, Subscribed>,
}

struct Subscribed {
    stale: Arc<AtomicBool>,
    watches: HashSet<i32>,
}

/// What a subscription wants from one kernel watch: any event, or events
/// on some entries of a watched directory. Events on the watched inode
/// itself (deleted, moved, unmounted) always count.
#[derive(Default)]
struct Interest {
    all: bool,
    names: HashSet<OsString>,
}

impl Watcher {
    /// New watches, drained by a thread for the life of the process; polled
    /// when the user has no inotify instance left.
    pub fn new() -> io::Result<Self> {
        let fd = match inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)
        {
            Ok(fd) => fd,
            Err(error) if exhausted(error) => {
                eprintln!("rho-watch: no inotify instance ({error}); polling watched paths");
                return Ok(Self(Mode::Polled));
            }
            Err(error) => return Err(error.into()),
        };
        let inner = Arc::new(Inner {
            fd,
            state: Mutex::default(),
        });
        let drained = inner.clone();
        std::thread::Builder::new()
            .name("rho-watch".into())
            .spawn(move || drain_forever(&drained))?;
        Ok(Self(Mode::Kernel(inner)))
    }

    /// The process's watcher.
    pub fn global() -> io::Result<Self> {
        static GLOBAL: OnceLock<Watcher> = OnceLock::new();
        if let Some(watcher) = GLOBAL.get() {
            return Ok(watcher.clone());
        }
        let watcher = Self::new()?;
        Ok(GLOBAL.get_or_init(|| watcher).clone())
    }

    /// Watch `contents` for any change, and `names` for being created,
    /// replaced or removed, or having their attributes changed, but not for
    /// what a directory among them contains. Each path's ancestors are
    /// watched for replacement, and symlinks along it are followed.
    pub fn watch<'a>(
        &self,
        contents: impl IntoIterator<Item = &'a Path>,
        names: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Subscription> {
        let contents: Vec<&Path> = contents.into_iter().collect();
        let names: Vec<&Path> = names.into_iter().collect();
        let (contents, names) = (contents.iter().copied(), names.iter().copied());
        let inner = match &self.0 {
            Mode::Kernel(inner) => inner,
            Mode::Polled => return Snapshot::subscribe(contents, names),
        };
        match inner.watch(contents.clone(), names.clone()) {
            Err(error)
                if rustix::io::Errno::from_io_error(&error) == Some(rustix::io::Errno::NOSPC) =>
            {
                // The user's watches are spent; this subscription polls.
                Snapshot::subscribe(contents, names)
            }
            watched => watched,
        }
    }

    /// Account for every change made so far.
    pub fn sync(&self) -> io::Result<()> {
        match &self.0 {
            Mode::Kernel(inner) => inner.drain(&mut inner.state.lock().unwrap()),
            Mode::Polled => Ok(()),
        }
    }
}

/// Whether `error` says the user, or the system, has no inotify instance
/// to give.
fn exhausted(error: rustix::io::Errno) -> bool {
    matches!(
        error,
        rustix::io::Errno::MFILE | rustix::io::Errno::NFILE | rustix::io::Errno::NOMEM
    )
}

impl Inner {
    fn watch<'a>(
        self: &Arc<Self>,
        contents: impl IntoIterator<Item = &'a Path>,
        names: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Subscription> {
        let mut state = self.state.lock().unwrap();
        // Queued events predate this subscription.
        self.drain(&mut state)?;
        let id = state.next;
        state.next += 1;
        let stale = Arc::new(AtomicBool::new(false));
        state.subscriptions.insert(
            id,
            Subscribed {
                stale: stale.clone(),
                watches: HashSet::new(),
            },
        );
        let subscription = Subscription(Kind::Kernel {
            inner: self.clone(),
            id,
            stale,
        });
        let mut adding = Adding {
            fd: &self.fd,
            state: &mut state,
            id,
            seen: HashSet::new(),
        };
        let result = (|| {
            for path in contents {
                adding.path(path, true, 0)?;
            }
            for path in names {
                adding.path(path, false, 0)?;
            }
            Ok::<(), io::Error>(())
        })();
        // A failed registration drops the partially built subscription too;
        // its cleanup takes this same mutex.
        drop(state);
        result?;
        Ok(subscription)
    }
}

/// Paths some cached result was derived from.
pub struct Subscription(Kind);

enum Kind {
    Kernel {
        inner: Arc<Inner>,
        id: u64,
        stale: Arc<AtomicBool>,
    },
    Polled {
        snapshot: Snapshot,
        stale: AtomicBool,
    },
}

impl Subscription {
    /// Whether any watched path may have changed since the subscription
    /// was made. Once stale, always stale.
    pub fn changed(&self) -> io::Result<bool> {
        match &self.0 {
            Kind::Kernel { inner, stale, .. } => {
                if !stale.load(Ordering::Acquire) {
                    inner.drain(&mut inner.state.lock().unwrap())?;
                }
                Ok(stale.load(Ordering::Acquire))
            }
            Kind::Polled { snapshot, stale } => {
                if !stale.load(Ordering::Acquire) && !snapshot.holds() {
                    stale.store(true, Ordering::Release);
                }
                Ok(stale.load(Ordering::Acquire))
            }
        }
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("Subscription");
        match &self.0 {
            Kind::Kernel { id, .. } => debug.field("id", id),
            Kind::Polled { snapshot, .. } => debug.field("polled", &snapshot.seen.len()),
        };
        debug.finish_non_exhaustive()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let Kind::Kernel { inner, id, .. } = &self.0 else {
            return;
        };
        let mut state = inner.state.lock().unwrap();
        let Some(subscribed) = state.subscriptions.remove(id) else {
            return;
        };
        for wd in subscribed.watches {
            let Some(interests) = state.watches.get_mut(&wd) else {
                continue;
            };
            interests.remove(id);
            if interests.is_empty() {
                state.watches.remove(&wd);
                // Fails if the kernel already dropped the watch.
                let _ = inotify::remove_watch(&inner.fd, wd);
            }
        }
    }
}

/// What a polled subscription saw of its paths when it was made: the same
/// paths a kernel subscription watches, each as [`Seen`].
struct Snapshot {
    contents: Vec<PathBuf>,
    names: Vec<PathBuf>,
    seen: Vec<(PathBuf, Option<Seen>)>,
}

/// What one path was: an entry that is there (or `None`, missing), as its
/// name is watched, and for a path whose contents are watched what a
/// write, or a change among a directory's entries, changes too.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    /// Where a symlink points.
    link: Option<PathBuf>,
    contents: Option<Contents>,
}

#[derive(Debug, PartialEq, Eq)]
struct Contents {
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    /// A directory's entries, by name, each as its own contents.
    entries: Vec<(OsString, u64, u64, (i64, i64), (i64, i64))>,
}

impl Snapshot {
    fn subscribe<'a>(
        contents: impl IntoIterator<Item = &'a Path>,
        names: impl IntoIterator<Item = &'a Path>,
    ) -> io::Result<Subscription> {
        let contents: Vec<PathBuf> = contents.into_iter().map(Path::to_owned).collect();
        let names: Vec<PathBuf> = names.into_iter().map(Path::to_owned).collect();
        let seen = look(&contents, &names)?;
        Ok(Subscription(Kind::Polled {
            snapshot: Snapshot {
                contents,
                names,
                seen,
            },
            stale: AtomicBool::new(false),
        }))
    }

    /// Whether every path is still as it was seen.
    fn holds(&self) -> bool {
        look(&self.contents, &self.names).is_ok_and(|now| now == self.seen)
    }
}

/// Every path `contents` and `names` cover, as [`Inner::watch`] watches
/// them: each one's ancestors and symlink targets, and its contents.
fn look(contents: &[PathBuf], names: &[PathBuf]) -> io::Result<Vec<(PathBuf, Option<Seen>)>> {
    let mut looking = Looking {
        seen: Vec::new(),
        visited: HashSet::new(),
    };
    for path in contents {
        looking.path(path, true, 0)?;
    }
    for path in names {
        looking.path(path, false, 0)?;
    }
    Ok(looking.seen)
}

struct Looking {
    seen: Vec<(PathBuf, Option<Seen>)>,
    visited: HashSet<(PathBuf, bool)>,
}

impl Looking {
    fn path(&mut self, path: &Path, contents: bool, links: usize) -> io::Result<()> {
        if links > MAX_LINKS {
            return Err(io::Error::other("watched symlink chain is too deep"));
        }
        if !self.visited.insert((path.to_owned(), contents)) {
            return Ok(());
        }
        if self.visited.len() > MAX_PATHS {
            return Err(io::Error::other("too many watched paths"));
        }
        let mut current = PathBuf::from("/");
        for component in path.components().skip(1) {
            current.push(component);
            let entry = entry(&current)?;
            let link = entry.as_ref().and_then(|entry| entry.link.clone());
            let missing = entry.is_none();
            self.seen.push((current.clone(), entry));
            if missing {
                return Ok(());
            }
            if let Some(target) = link {
                let target = match target.is_absolute() {
                    true => target,
                    false => current.parent().unwrap().join(target),
                };
                self.path(&target, contents, links + 1)?;
            }
        }
        if contents && let Some(seen) = contents_of(path)? {
            self.seen.push((path.to_owned(), Some(seen)));
        }
        Ok(())
    }
}

/// The entry at `path` itself, not what a symlink there points to.
fn entry(path: &Path) -> io::Result<Option<Seen>> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if absent(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let link = match meta.file_type().is_symlink() {
        true => Some(std::fs::read_link(path)?),
        false => None,
    };
    Ok(Some(Seen {
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        uid: meta.uid(),
        gid: meta.gid(),
        link,
        contents: None,
    }))
}

/// A file or directory at `path`, through symlinks, with what it holds.
fn contents_of(path: &Path) -> io::Result<Option<Seen>> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() || meta.is_dir() => meta,
        Ok(_) => return Ok(None),
        Err(error) if absent(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut entries = Vec::new();
    if meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let Ok(child) = entry.metadata() else {
                // Gone since the directory was read: the next look differs.
                continue;
            };
            entries.push((
                entry.file_name(),
                child.ino(),
                child.size(),
                (child.mtime(), child.mtime_nsec()),
                (child.ctime(), child.ctime_nsec()),
            ));
        }
        entries.sort();
    }
    Ok(Some(Seen {
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        uid: meta.uid(),
        gid: meta.gid(),
        link: None,
        contents: Some(Contents {
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            entries,
        }),
    }))
}

/// Whether `error` says nothing is at the path.
fn absent(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        || rustix::io::Errno::from_io_error(error) == Some(rustix::io::Errno::NOTDIR)
}

struct Adding<'a> {
    fd: &'a OwnedFd,
    state: &'a mut State,
    id: u64,
    seen: HashSet<(PathBuf, bool)>,
}

impl Adding<'_> {
    fn path(&mut self, path: &Path, contents: bool, links: usize) -> io::Result<()> {
        if links > MAX_LINKS {
            return Err(io::Error::other("watched symlink chain is too deep"));
        }
        if !self.seen.insert((path.to_owned(), contents)) {
            return Ok(());
        }
        if self.seen.len() > MAX_PATHS {
            return Err(io::Error::other("too many watched paths"));
        }
        let mut parent = PathBuf::from("/");
        for component in path.components().skip(1) {
            let name = component.as_os_str();
            match self.add(&parent) {
                Ok(interest) => {
                    interest.names.insert(name.to_owned());
                }
                // A missing ancestor's creation shows in the last one watched.
                Err(error)
                    if error == rustix::io::Errno::NOENT || error == rustix::io::Errno::NOTDIR =>
                {
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            }
            parent.push(name);
            if let Ok(target) = std::fs::read_link(&parent) {
                let target = if target.is_absolute() {
                    target
                } else {
                    parent.parent().unwrap().join(target)
                };
                self.path(&target, contents, links + 1)?;
            }
        }
        // For names, the parent's watch reports replacement and attribute
        // changes. A file's own watch also sees writes through hard links
        // in other directories.
        if contents && (path.is_dir() || path.is_file()) {
            match self.add(path) {
                Ok(interest) => interest.all = true,
                Err(error)
                    if error == rustix::io::Errno::NOENT || error == rustix::io::Errno::NOTDIR => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn add(&mut self, path: &Path) -> rustix::io::Result<&mut Interest> {
        let wd = inotify::add_watch(
            self.fd,
            path,
            WatchFlags::MODIFY
                | WatchFlags::ATTRIB
                | WatchFlags::CLOSE_WRITE
                | WatchFlags::CREATE
                | WatchFlags::DELETE
                | WatchFlags::MOVED_FROM
                | WatchFlags::MOVED_TO
                | WatchFlags::DELETE_SELF
                | WatchFlags::MOVE_SELF,
        )?;
        self.state
            .subscriptions
            .get_mut(&self.id)
            .unwrap()
            .watches
            .insert(wd);
        Ok(self
            .state
            .watches
            .entry(wd)
            .or_default()
            .entry(self.id)
            .or_default())
    }
}

impl Inner {
    fn drain(&self, state: &mut State) -> io::Result<()> {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        loop {
            let event = match reader.next() {
                Ok(event) => event,
                Err(error) if error == rustix::io::Errno::AGAIN => return Ok(()),
                Err(error) => {
                    state.all_stale();
                    return Err(error.into());
                }
            };
            let flags = event.events();
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                state.all_stale();
                continue;
            }
            let wd = event.wd();
            let itself = flags.intersects(
                ReadFlags::IGNORED
                    | ReadFlags::UNMOUNT
                    | ReadFlags::DELETE_SELF
                    | ReadFlags::MOVE_SELF,
            );
            let Some(interests) = state.watches.get(&wd) else {
                continue;
            };
            let name = event
                .file_name()
                .map(|name| OsStr::from_bytes(name.to_bytes()));
            for (id, interest) in interests {
                if itself || interest.all || name.is_some_and(|name| interest.names.contains(name))
                {
                    state.subscriptions[id].stale.store(true, Ordering::Release);
                }
            }
            if flags.contains(ReadFlags::IGNORED) {
                // The kernel dropped the watch.
                state.watches.remove(&wd);
            }
        }
    }
}

impl State {
    fn all_stale(&self) {
        for subscribed in self.subscriptions.values() {
            subscribed.stale.store(true, Ordering::Release);
        }
    }
}

fn drain_forever(inner: &Inner) {
    loop {
        let mut fds = [rustix::event::PollFd::new(
            &inner.fd,
            rustix::event::PollFlags::IN,
        )];
        match rustix::event::poll(&mut fds, None) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return,
        }
        let _ = inner.drain(&mut inner.state.lock().unwrap());
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn failed_subscription_returns_and_releases_partial_watches() {
        let Some(watcher) = kernel() else { return };
        let root = tempfile::tempdir().unwrap();
        let paths = (0..=MAX_PATHS)
            .map(|i| root.path().join(format!("missing-{i}")))
            .collect::<Vec<_>>();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = watcher.watch([], paths.iter().map(PathBuf::as_path));
            assert_eq!(result.unwrap_err().to_string(), "too many watched paths");
            let Mode::Kernel(inner) = &watcher.0 else {
                panic!("polled")
            };
            let state = inner.state.lock().unwrap();
            assert!(state.subscriptions.is_empty());
            assert!(state.watches.is_empty());
            drop(state);
            let subscription = watch(&watcher, &[], &[root.path().join("later")]);
            std::fs::write(root.path().join("later"), "changed").unwrap();
            assert!(subscription.changed().unwrap());
            sent.send(()).unwrap();
        });
        received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("failed watch registration deadlocked");
    }

    /// Kernel watches, or `None` (the test passes over them) where the
    /// user has no inotify instance left.
    fn kernel() -> Option<Watcher> {
        let watcher = Watcher::new().unwrap();
        match watcher.0 {
            Mode::Kernel(_) => Some(watcher),
            Mode::Polled => {
                eprintln!("no inotify instance: kernel watches untested");
                None
            }
        }
    }

    fn watch(watcher: &Watcher, contents: &[PathBuf], names: &[PathBuf]) -> Subscription {
        watcher
            .watch(
                contents.iter().map(PathBuf::as_path),
                names.iter().map(PathBuf::as_path),
            )
            .unwrap()
    }

    #[test]
    fn symlink_targets_retargeting_and_ancestor_replacement() {
        let Some(watcher) = kernel() else { return };
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("dir")).unwrap();
        std::fs::write(root.path().join("dir/value"), "one").unwrap();
        symlink("dir/value", root.path().join("link")).unwrap();
        let paths = [root.path().join("link")];
        let subscription = watch(&watcher, &paths, &[]);
        assert!(!subscription.changed().unwrap());
        std::fs::write(root.path().join("dir/value"), "two").unwrap();
        assert!(subscription.changed().unwrap());
        let subscription = watch(&watcher, &paths, &[]);
        std::fs::rename(root.path().join("dir"), root.path().join("old")).unwrap();
        assert!(subscription.changed().unwrap());
        let subscription = watch(&watcher, &paths, &[]);
        std::fs::remove_file(root.path().join("link")).unwrap();
        symlink("old/value", root.path().join("link")).unwrap();
        assert!(subscription.changed().unwrap());
    }

    #[test]
    fn writes_through_hard_links_invalidate() {
        let Some(watcher) = kernel() else { return };
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("other")).unwrap();
        let input = root.path().join("input");
        let alias = root.path().join("other/alias");
        std::fs::write(&input, "one").unwrap();
        std::fs::hard_link(&input, &alias).unwrap();
        let subscription = watch(&watcher, &[input], &[]);
        assert!(!subscription.changed().unwrap());
        std::fs::write(alias, "two").unwrap();
        assert!(subscription.changed().unwrap());
    }

    #[test]
    fn names_see_creation_and_removal_but_not_contents() {
        let Some(watcher) = kernel() else { return };
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("dir");
        std::fs::create_dir(&dir).unwrap();
        let subscription = watch(&watcher, &[], &[dir.clone(), root.path().join("missing")]);
        std::fs::write(dir.join("inside"), "x").unwrap();
        std::fs::write(root.path().join("unrelated"), "x").unwrap();
        assert!(!subscription.changed().unwrap());
        std::fs::write(root.path().join("missing"), "x").unwrap();
        assert!(subscription.changed().unwrap());
    }

    #[test]
    fn subscriptions_share_watches_independently() {
        let Some(watcher) = kernel() else { return };
        let root = tempfile::tempdir().unwrap();
        let (one, two) = (root.path().join("one"), root.path().join("two"));
        std::fs::write(&one, "").unwrap();
        std::fs::write(&two, "").unwrap();
        let first = watch(&watcher, std::slice::from_ref(&one), &[]);
        let second = watch(&watcher, std::slice::from_ref(&two), &[]);
        let both = watch(&watcher, &[one.clone(), two.clone()], &[]);
        std::fs::write(&two, "x").unwrap();
        assert!(!first.changed().unwrap());
        assert!(second.changed().unwrap() && both.changed().unwrap());
        // Dropping a subscription keeps the watches others share.
        drop(both);
        std::fs::write(&one, "x").unwrap();
        assert!(first.changed().unwrap());
        drop((first, second));
        let Mode::Kernel(inner) = &watcher.0 else {
            panic!("polled")
        };
        assert!(inner.state.lock().unwrap().watches.is_empty());
    }

    /// Past one tick of the filesystem's clock, which a polled watch needs
    /// to tell a same-sized write from none.
    fn tick() {
        std::thread::sleep(std::time::Duration::from_millis(30));
    }

    /// Polled, as when the user has no inotify instance left, a watch sees
    /// what a kernel watch does: writes, through a symlink and a hard link
    /// too, retargeting, an ancestor's replacement, and a name's creation,
    /// but not what a directory watched by name comes to hold.
    #[test]
    fn polled_watches_see_what_kernel_watches_do() {
        let watcher = Watcher(Mode::Polled);
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("dir")).unwrap();
        std::fs::write(root.path().join("dir/value"), "one").unwrap();
        symlink("dir/value", root.path().join("link")).unwrap();
        let paths = [root.path().join("link")];
        let subscription = watch(&watcher, &paths, &[]);
        tick();
        assert!(!subscription.changed().unwrap());
        std::fs::write(root.path().join("dir/value"), "two").unwrap();
        assert!(subscription.changed().unwrap());
        assert!(subscription.changed().unwrap(), "once stale, always");
        let subscription = watch(&watcher, &paths, &[]);
        std::fs::rename(root.path().join("dir"), root.path().join("old")).unwrap();
        assert!(subscription.changed().unwrap());
        let subscription = watch(&watcher, &paths, &[]);
        std::fs::remove_file(root.path().join("link")).unwrap();
        symlink("old/value", root.path().join("link")).unwrap();
        assert!(subscription.changed().unwrap());

        std::fs::create_dir(root.path().join("other")).unwrap();
        let input = root.path().join("input");
        std::fs::write(&input, "one").unwrap();
        std::fs::hard_link(&input, root.path().join("other/alias")).unwrap();
        let subscription = watch(&watcher, std::slice::from_ref(&input), &[]);
        tick();
        std::fs::write(root.path().join("other/alias"), "two").unwrap();
        assert!(subscription.changed().unwrap());

        let dir = root.path().join("named");
        std::fs::create_dir(&dir).unwrap();
        let subscription = watch(&watcher, &[], &[dir.clone(), root.path().join("missing")]);
        std::fs::write(dir.join("inside"), "x").unwrap();
        std::fs::write(root.path().join("unrelated"), "x").unwrap();
        assert!(!subscription.changed().unwrap());
        std::fs::write(root.path().join("missing"), "x").unwrap();
        assert!(subscription.changed().unwrap());

        let held = root.path().join("held");
        std::fs::create_dir(&held).unwrap();
        let subscription = watch(&watcher, std::slice::from_ref(&held), &[]);
        assert!(!subscription.changed().unwrap());
        std::fs::write(held.join("new"), "x").unwrap();
        assert!(
            subscription.changed().unwrap(),
            "a watched directory's entries"
        );
    }

    /// A polled watch refuses as many paths as a kernel one.
    #[test]
    fn polled_watches_are_bounded_too() {
        let root = tempfile::tempdir().unwrap();
        let paths = (0..=MAX_PATHS)
            .map(|i| root.path().join(format!("missing-{i}")))
            .collect::<Vec<_>>();
        let result = Watcher(Mode::Polled).watch([], paths.iter().map(PathBuf::as_path));
        assert_eq!(result.unwrap_err().to_string(), "too many watched paths");
    }
}

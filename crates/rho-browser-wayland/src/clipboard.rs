//! The clipboard between Chrome and the window. What Chrome copies goes to
//! the window as [`BrowserEvent::Copied`]; the window's clipboard is offered
//! to Chrome ([`BrowserSession::offer_clipboard`]) just before a paste
//! reaches it, in order with the keys. The primary selection stays
//! between Chrome's own surfaces: the window has none to share.

use std::io::{Read as _, Write as _};

use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    request_data_device_client_selection, set_data_device_focus, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::{delegate_data_device, delegate_primary_selection};

use super::*;

/// The types text goes by on Wayland, the one asked for first.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
    "STRING",
];

/// The most of a copy read from Chrome.
const MAX_COPY_BYTES: u64 = 16 << 20;

/// The clipboard's protocol state, held in the compositor's [`State`].
pub(crate) struct Selections {
    data_device: DataDeviceState,
    primary: PrimarySelectionState,
}

impl Selections {
    pub(crate) fn new<K: BrowserPageKey>(dh: &DisplayHandle) -> Self {
        Self {
            data_device: DataDeviceState::new::<State<K>>(dh),
            primary: PrimarySelectionState::new::<State<K>>(dh),
        }
    }
}

/// The text type to read a selection offered in `types` by, if any.
fn text_type(types: &[String]) -> Option<&'static str> {
    TEXT_TYPES
        .into_iter()
        .find(|wanted| types.iter().any(|offered| offered == wanted))
}

/// The keyboard went to `client`: its selections follow.
pub(crate) fn focus<K: BrowserPageKey>(
    state: &State<K>,
    seat: &Seat<State<K>>,
    client: Option<Client>,
) {
    set_data_device_focus(&state.display_handle, seat, client.clone());
    set_primary_focus(&state.display_handle, seat, client);
}

/// Makes `text` the clipboard Chrome pastes from.
pub(crate) fn offer<K: BrowserPageKey>(state: &mut State<K>, text: Arc<str>) {
    let types = TEXT_TYPES.into_iter().map(str::to_owned).collect();
    set_data_device_selection(&state.display_handle, &state.seat, types, text);
}

fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    use std::os::fd::FromRawFd as _;
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: pipe2 succeeded, so both are open and owned by nothing else.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Reads the clipboard Chrome holds, as `mime`, off the compositor's
/// thread, and tells it to the window.
fn read_copy<K: BrowserPageKey>(state: &mut State<K>, seat: &Seat<State<K>>, mime: &str) {
    let (read, write) = match pipe() {
        Ok(pipe) => pipe,
        Err(error) => return tracing::warn!(%error, "cannot read Chrome's copy"),
    };
    if let Err(error) = request_data_device_client_selection(seat, mime.to_owned(), write) {
        return tracing::debug!(%error, "Chrome's copy went before it was read");
    }
    let _ = state.display_handle.flush_clients();
    let events: Vec<BrowserEventSender> = state
        .windows
        .values()
        .map(|window| window.events.clone())
        .collect();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = std::fs::File::from(read)
            .take(MAX_COPY_BYTES)
            .read_to_end(&mut bytes);
        let text = match read.map(|_| String::from_utf8(bytes)) {
            Ok(Ok(text)) => text,
            Ok(Err(_)) => return tracing::debug!("Chrome's copy is not UTF-8"),
            Err(error) => return tracing::debug!(%error, "cannot read Chrome's copy"),
        };
        let text: Arc<str> = text.into();
        for events in events {
            events.send(BrowserEvent::Copied(text.clone()));
        }
    });
}

impl<K: BrowserPageKey> SelectionHandler for State<K> {
    /// The text the window offered.
    type SelectionUserData = Arc<str>;

    /// Chrome copied: its text is read off the window's thread and told
    /// to the window.
    fn new_selection(
        &mut self,
        target: SelectionTarget,
        source: Option<SelectionSource>,
        seat: Seat<Self>,
    ) {
        if target != SelectionTarget::Clipboard {
            return;
        }
        let Some(mime) = source.and_then(|source| text_type(&source.mime_types())) else {
            return;
        };
        // Smithay tells of the selection before it holds it: it is read
        // once the request is done.
        self.loop_handle
            .insert_idle(move |state| read_copy(state, &seat, mime));
    }

    /// Chrome pastes what the window offered.
    fn send_selection(
        &mut self,
        _target: SelectionTarget,
        _mime: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        text: &Arc<str>,
    ) {
        let text = text.clone();
        thread::spawn(move || {
            if let Err(error) = std::fs::File::from(fd).write_all(text.as_bytes()) {
                tracing::debug!(%error, "Chrome stopped reading a paste");
            }
        });
    }
}

impl<K: BrowserPageKey> DataDeviceHandler for State<K> {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.selections.data_device
    }
}

impl<K: BrowserPageKey> ClientDndGrabHandler for State<K> {}
impl<K: BrowserPageKey> ServerDndGrabHandler for State<K> {}

impl<K: BrowserPageKey> PrimarySelectionHandler for State<K> {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.selections.primary
    }
}

delegate_data_device!(@<K: BrowserPageKey> State<K>);
delegate_primary_selection!(@<K: BrowserPageKey> State<K>);

#[cfg(test)]
mod tests {
    use super::*;

    fn types(types: &[&str]) -> Vec<String> {
        types.iter().map(|t| (*t).to_owned()).collect()
    }

    /// Chrome offers HTML first and text after it; the text is read, in
    /// UTF-8 when it says so. A copy of no text (an image) is not read.
    #[test]
    fn a_copy_is_read_as_text_by_the_best_type_offered() {
        assert_eq!(
            text_type(&types(&[
                "text/html",
                "UTF8_STRING",
                "text/plain;charset=utf-8"
            ])),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(text_type(&types(&["text/html", "STRING"])), Some("STRING"));
        assert_eq!(text_type(&types(&["image/png"])), None);
    }
}

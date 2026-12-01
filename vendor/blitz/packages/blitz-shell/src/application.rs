use crate::event::{BlitzShellEvent, BlitzShellProxy};

use crate::ShellRenderer;
use blitz_traits::events::{BlitzPasteEvent, ClipboardImage, Pasted};
use blitz_traits::shell::ClipboardRequest;
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::time::Duration;
use web_time::Instant;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::WindowId;

use winit::{
    data_transfer::{DataTransferSendBuilder, TypeHint},
    event_loop::AsyncRequestSerial,
};

#[cfg(target_os = "macos")]
use winit::platform::macos::ApplicationHandlerExtMacOS;

use crate::{View, WindowConfig};

pub struct BlitzApplication<Rend: ShellRenderer> {
    pub windows: HashMap<WindowId, View<Rend>>,
    pub pending_windows: Vec<WindowConfig<Rend>>,
    pub proxy: BlitzShellProxy,
    pub event_queue: Receiver<BlitzShellEvent>,
    /// Reads of the clipboard that started, by the serial their data arrives with.
    pending_clipboard: HashMap<AsyncRequestSerial, (ClipboardRead, Reading)>,
    /// Reads of the clipboard that could not start yet, tried again until they do.
    unstarted_clipboard: Vec<ClipboardRead>,
    #[cfg(feature = "devtools")]
    pub(crate) devtools: crate::devtools::DevtoolsState,
}

/// How long a read of the clipboard's text may take, from its request to its answer. A read
/// that cannot start, as on Wayland before the compositor has sent the window the selection
/// (our own just after a copy, too), is tried again until then. When the time runs out, the
/// request is answered with no text, so that the node that asked is not left waiting.
const CLIPBOARD_PATIENCE: Duration = Duration::from_secs(1);

/// How often a read of the clipboard that could not start is tried again.
const CLIPBOARD_RETRY: Duration = Duration::from_millis(20);

/// One read of the clipboard: the window and request it answers, and when it was asked.
#[derive(Clone, Copy)]
struct ClipboardRead {
    window_id: WindowId,
    request: ClipboardRequest,
    since: Instant,
}

/// What a read of the clipboard fetches: its text, or, when it holds none, an image, by its
/// MIME type.
#[derive(Clone, Copy)]
enum Reading {
    Text,
    Image(&'static str),
}

/// The image types a paste takes from a clipboard that holds no text, as winit hints them and
/// by their MIME types, in the order it prefers them.
const PASTED_IMAGES: [(&str, &str); 5] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
    ("svg", "image/svg+xml"),
];

/// What to fetch of the clipboard `id`: its text if it holds any, else the image it holds of a
/// type a paste takes. A platform that cannot list the clipboard's types has its text read, as
/// before images could be pasted; one that lists neither has nothing to read yet.
fn clipboard_reading(
    event_loop: &dyn ActiveEventLoop,
    id: winit::data_transfer::DataTransferId,
) -> Option<(TypeHint, Reading)> {
    let Ok(source) = event_loop.data_transfer(id) else {
        return Some((TypeHint::Plaintext, Reading::Text));
    };
    if source.has_type(&TypeHint::Plaintext) {
        return Some((TypeHint::Plaintext, Reading::Text));
    }
    PASTED_IMAGES.iter().find_map(|&(extension, mime)| {
        let hint = TypeHint::Image {
            extension_hint: Some(extension),
        };
        source
            .has_type(&hint)
            .then_some((hint, Reading::Image(mime)))
    })
}

/// Whether a document or (recursively) any of its sub-documents has the
/// given id
fn document_contains_id(doc: &blitz_dom::BaseDocument, doc_id: usize) -> bool {
    if doc.id() == doc_id {
        return true;
    }
    doc.sub_document_node_ids().iter().any(|&node_id| {
        doc.get_node(node_id)
            .and_then(|node| node.subdoc())
            .is_some_and(|sub_doc| document_contains_id(&sub_doc.inner(), doc_id))
    })
}

impl<Rend: ShellRenderer> BlitzApplication<Rend> {
    pub fn new(proxy: BlitzShellProxy, event_queue: Receiver<BlitzShellEvent>) -> Self {
        #[allow(unused_mut)]
        let mut app = BlitzApplication {
            windows: HashMap::new(),
            pending_windows: Vec::new(),
            proxy,
            event_queue,
            pending_clipboard: HashMap::new(),
            unstarted_clipboard: Vec::new(),
            #[cfg(feature = "devtools")]
            devtools: Default::default(),
        };

        #[cfg(feature = "devtools")]
        app.start_cdp_server_from_env();

        app
    }

    pub fn add_window(&mut self, window_config: WindowConfig<Rend>) {
        self.pending_windows.push(window_config);
    }

    fn window_mut_by_doc_id(&mut self, doc_id: usize) -> Option<&mut View<Rend>> {
        self.windows
            .values_mut()
            .find(|w| document_contains_id(&w.doc.inner(), doc_id))
    }

    /// Starts `read`, or keeps it to try again (see [`CLIPBOARD_PATIENCE`]).
    fn start_clipboard_read(&mut self, event_loop: &dyn ActiveEventLoop, read: ClipboardRead) {
        if let Ok(Some(id)) = event_loop.clipboard()
            && let Some((hint, reading)) = clipboard_reading(event_loop, id)
            && let Ok(serial) = event_loop.fetch_data_transfer(id, &hint)
        {
            self.pending_clipboard.insert(serial, (read, reading));
        } else {
            self.unstarted_clipboard.push(read);
        }
    }

    /// Tries the clipboard reads that could not start again and answers the ones out of time
    /// with no text: when the next is due.
    fn tend_clipboard_reads(&mut self, event_loop: &dyn ActiveEventLoop) -> Option<Instant> {
        if self.unstarted_clipboard.is_empty() && self.pending_clipboard.is_empty() {
            return None;
        }
        let now = Instant::now();
        for read in std::mem::take(&mut self.unstarted_clipboard) {
            if now >= read.since + CLIPBOARD_PATIENCE {
                self.answer_paste(read, None);
            } else {
                self.start_clipboard_read(event_loop, read);
            }
        }
        let expired: Vec<AsyncRequestSerial> = self
            .pending_clipboard
            .iter()
            .filter(|(_, (read, _))| now >= read.since + CLIPBOARD_PATIENCE)
            .map(|(serial, _)| *serial)
            .collect();
        for serial in expired {
            if let Some((read, _)) = self.pending_clipboard.remove(&serial) {
                self.answer_paste(read, None);
            }
        }
        let retry = (!self.unstarted_clipboard.is_empty()).then(|| now + CLIPBOARD_RETRY);
        let expiry = self
            .pending_clipboard
            .values()
            .map(|(read, _)| read.since + CLIPBOARD_PATIENCE)
            .min();
        retry.into_iter().chain(expiry).min()
    }

    /// Redraws the windows whose time to wake has come: when the next is due.
    fn wake_windows(&mut self) -> Option<Instant> {
        let now = Instant::now();
        self.windows
            .values_mut()
            .filter_map(|view| view.wake(now))
            .min()
    }

    /// Answers `read` with what the clipboard held, or with nothing when it could not be read.
    fn answer_paste(&mut self, read: ClipboardRead, content: Option<Pasted>) {
        #[cfg(feature = "tracing")]
        if content.is_none() {
            tracing::warn!("could not read the clipboard");
        }
        let Some(window) = self.windows.get_mut(&read.window_id) else {
            return;
        };
        window
            .doc
            .handle_ui_event(blitz_traits::events::UiEvent::Paste(BlitzPasteEvent {
                content,
                request: Some(read.request),
            }));
        window.request_redraw();
        self.proxy.send_event(BlitzShellEvent::Poll {
            window_id: read.window_id,
        });
    }

    pub fn handle_blitz_shell_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: BlitzShellEvent,
    ) {
        match event {
            BlitzShellEvent::SetClipboardText { text } => {
                let data = DataTransferSendBuilder::new(text)
                    .with_type(TypeHint::Plaintext, |text, _| Some(text.clone()))
                    .build();
                if let Err(_error) = event_loop.set_clipboard(data) {
                    #[cfg(feature = "tracing")]
                    tracing::error!("Failed to set clipboard: {_error}");
                }
            }
            BlitzShellEvent::SetClipboardData { hint, bytes } => {
                let data = DataTransferSendBuilder::new(bytes)
                    .with_type(hint, |bytes, _| Some(bytes.clone()))
                    .build();
                if let Err(_error) = event_loop.set_clipboard(data) {
                    #[cfg(feature = "tracing")]
                    tracing::error!("Failed to set clipboard: {_error}");
                }
            }
            BlitzShellEvent::RequestClipboard { window_id, request } => {
                self.start_clipboard_read(
                    event_loop,
                    ClipboardRead {
                        window_id,
                        request,
                        since: Instant::now(),
                    },
                );
            }
            BlitzShellEvent::Poll { window_id } => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    window.poll();
                };
            }
            BlitzShellEvent::CloseWindow { window_id } => {
                // Drop window before exiting event loop
                // See https://github.com/rust-windowing/winit/issues/4135
                let window = self.windows.remove(&window_id);
                drop(window);
                if self.windows.is_empty() {
                    event_loop.exit();
                }
            }
            BlitzShellEvent::ResumeReady { window_id } => {
                // The renderer fires `on_ready` after it has sent on the
                // channel, so `complete_resume` should always succeed here.
                // If a stale event survives a suspend, dropping it is safe.
                if let Some(window) = self.windows.get_mut(&window_id) {
                    let ok = window.complete_resume();
                    debug_assert!(ok, "ResumeReady received but renderer not ready");
                }
            }
            BlitzShellEvent::RequestRedraw { doc_id } => {
                // TODO: Handle multiple documents per window
                if let Some(window) = self.window_mut_by_doc_id(doc_id) {
                    window.request_redraw();
                }
            }

            #[cfg(feature = "accessibility")]
            BlitzShellEvent::Accessibility { window_id, data } => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    match &*data {
                        accesskit_xplat::WindowEvent::InitialTreeRequested => {
                            window.build_accessibility_tree();
                        }
                        accesskit_xplat::WindowEvent::AccessibilityDeactivated => {
                            // TODO
                        }
                        accesskit_xplat::WindowEvent::ActionRequested(_req) => {
                            // TODO
                        }
                    }
                }
            }
            #[cfg(feature = "devtools")]
            BlitzShellEvent::DevtoolsPoll => self.process_devtools_messages(),
            #[cfg(feature = "devtools")]
            BlitzShellEvent::OpenDevtools { doc_id } => self.open_devtools(doc_id),
            BlitzShellEvent::Embedder(_) => {
                // Do nothing. Should be handled by embedders (if required).
            }
            BlitzShellEvent::Navigate(_opts) => {
                // Do nothing. Should be handled by embedders (if required).
            }
            BlitzShellEvent::NavigationLoad { .. } => {
                // Do nothing. Should be handled by embedders (if required).
            }
            #[cfg(target_arch = "wasm32")]
            BlitzShellEvent::ResizeSettleCheck { window_id } => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    window.apply_pending_resize_if_settled();
                }
            }
        }
    }
}

impl<Rend: ShellRenderer> ApplicationHandler for BlitzApplication<Rend> {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        // Resume existing windows
        for view in self.windows.values_mut() {
            view.resume();
        }

        // Initialise pending windows. The renderer's resume is non-blocking —
        // on native it finishes inline, on wasm32 it spawns a future that will
        // dispatch BlitzShellEvent::ResumeReady when init completes. Either way
        // we insert the view immediately so the event handler can find it.
        for window_config in self.pending_windows.drain(..) {
            let mut view = View::init(window_config, event_loop, &self.proxy);
            view.resume();
            self.windows.insert(view.window_id(), view);
        }
    }

    fn destroy_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {
        for view in self.windows.values_mut() {
            view.suspend();
        }
    }

    fn resumed(&mut self, _event_loop: &dyn ActiveEventLoop) {
        // TODO
    }

    fn suspended(&mut self, _event_loop: &dyn ActiveEventLoop) {
        // TODO
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::DataTransferReceived { serial, value, .. } = &event
            && let Some(&(read, reading)) = self.pending_clipboard.get(serial)
        {
            let result = match reading {
                Reading::Text => value.try_as_string().map(Pasted::Text),
                Reading::Image(mime) => value.try_as_bytes().map(|bytes| {
                    Pasted::Image(ClipboardImage { mime, bytes })
                }),
            };
            if result
                .as_ref()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
            {
                return;
            }
            self.pending_clipboard.remove(serial);
            self.answer_paste(read, result.ok());
            return;
        }
        // Exit the app when window close is requested.
        if matches!(event, WindowEvent::CloseRequested) {
            // Drop window before exiting event loop
            // See https://github.com/rust-windowing/winit/issues/4135
            let window = self.windows.remove(&window_id);
            drop(window);
            if self.windows.is_empty() {
                event_loop.exit();
            }
            return;
        }

        #[cfg(feature = "devtools")]
        if self.handle_picker_event(window_id, &event) {
            return;
        }

        if let Some(window) = self.windows.get_mut(&window_id) {
            window.handle_winit_event(event_loop, event);
        }
        self.proxy.send_event(BlitzShellEvent::Poll { window_id });
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        while let Ok(event) = self.event_queue.try_recv() {
            self.handle_blitz_shell_event(event_loop, event);
        }
    }

    #[cfg(target_os = "macos")]
    fn macos_handler(&mut self) -> Option<&mut dyn ApplicationHandlerExtMacOS> {
        Some(self)
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        let clipboard = self.tend_clipboard_reads(event_loop);
        let windows = self.wake_windows();
        event_loop.set_control_flow(match clipboard.into_iter().chain(windows).min() {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
        #[cfg(target_os = "ios")]
        for view in self.windows.values_mut() {
            if view.ios_request_redraw.get() {
                view.window.request_redraw();
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl<Rend: ShellRenderer> ApplicationHandlerExtMacOS for BlitzApplication<Rend> {
    fn standard_key_binding(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        action: &str,
    ) {
        if let Some(window) = self.windows.get_mut(&window_id) {
            window.handle_apple_standard_keybinding(action);
            self.proxy.send_event(BlitzShellEvent::Poll { window_id });
        }
    }
}

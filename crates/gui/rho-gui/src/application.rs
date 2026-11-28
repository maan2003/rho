//! rho-gui as the desktop's one running rho: it owns `dev.rho.Gui` on the
//! session bus and answers `org.freedesktop.Application` there, the freedesktop
//! Desktop Entry spec's D-Bus activation. Only one rho-gui may run (it holds
//! the client database), so whatever would start a second one hands the first
//! what it was started with instead: drv-appd through the app's shim, a desktop
//! through `DBusActivatable`, or a second `rho-gui <link>`, which finds the
//! name taken.
//!
//! Everything that arrives here is untrusted. A link only opens the prompt that
//! asks the user to name its host; nothing attaches without them.

use std::collections::HashMap;
use std::sync::Arc;

use dioxus_native::winit::window::{UserAttentionType, Window};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use rho_gui_frame::Frame;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::{OwnedValue, Value};

/// The desktop app id, which the spec makes the bus name.
pub const NAME: &str = "dev.rho.Gui";
/// The spec's object path for [`NAME`].
const PATH: &str = "/dev/rho/Gui";
const INTERFACE: &str = "org.freedesktop.Application";
/// The `platform_data` key of a Wayland xdg-activation token.
const ACTIVATION_TOKEN: &str = "activation-token";

/// What the running rho-gui is asked. The activation token that comes
/// with it is not kept: winit cannot hand it to the compositor.
#[derive(Debug)]
enum Request {
    /// Bring the window forward and ask about each link.
    Open { uris: Vec<String> },
    /// Bring the window forward.
    Activate,
}

/// What [`claim`] found.
pub enum Claim {
    /// The name is this process's. What is asked of it waits in here until
    /// [`serve`] has a window to answer with, so nothing that comes during
    /// startup is lost.
    Ours(Service),
    /// Another rho-gui owns it and was handed what this one was started with.
    HandedOff,
}

pub struct Service {
    /// Owns the name and serves the interface while it lives.
    bus: zbus::blocking::Connection,
    requests: UnboundedReceiver<Request>,
}

struct Application {
    requests: UnboundedSender<Request>,
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, _platform_data: HashMap<String, OwnedValue>) {
        let _ = self.requests.unbounded_send(Request::Activate);
    }

    fn open(&self, uris: Vec<String>, _platform_data: HashMap<String, OwnedValue>) {
        let _ = self.requests.unbounded_send(Request::Open { uris });
    }

    fn activate_action(
        &self,
        action_name: String,
        _parameter: Vec<OwnedValue>,
        _platform_data: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported(format!(
            "rho-gui has no action {action_name:?}"
        )))
    }
}

/// Takes [`NAME`] on the session bus, before anything else of rho-gui starts.
/// With `link`, the link this process was started with: it is the first
/// request when the name is ours, and it is handed to the owner when it is not.
pub fn claim(link: Option<String>) -> zbus::Result<Claim> {
    let (sender, requests) = unbounded();
    if let Some(link) = &link {
        let _ = sender.unbounded_send(Request::Open {
            uris: vec![link.clone()],
        });
    }
    let bus = zbus::blocking::connection::Builder::session()?
        .serve_at(PATH, Application { requests: sender })?
        .build()?;
    // zbus answers `Exists` with `NameTaken`.
    match bus.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            Ok(Claim::Ours(Service { bus, requests }))
        }
        Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
            hand_off(&bus, link)?;
            Ok(Claim::HandedOff)
        }
        Err(error) => Err(error),
    }
}

/// Asks the rho-gui that owns [`NAME`] to open `link`, or to come forward,
/// with the activation token this process was started with, if any.
fn hand_off(bus: &zbus::blocking::Connection, link: Option<String>) -> zbus::Result<()> {
    let mut platform_data: HashMap<&str, Value<'_>> = HashMap::new();
    if let Ok(token) = std::env::var("XDG_ACTIVATION_TOKEN") {
        platform_data.insert(ACTIVATION_TOKEN, Value::from(token));
    }
    match link {
        Some(link) => bus.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "Open",
            &(vec![link], platform_data),
        )?,
        None => bus.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "Activate",
            &(platform_data,),
        )?,
    };
    Ok(())
}

/// Answers what is asked of the name with the window, from now on and what
/// waited for it first. Only `rho://` links are taken; each asks the user
/// to name the host it reaches.
pub async fn serve(service: Service, frame: Frame, window: Arc<dyn Window>) {
    // The name goes with the connection; it is held as long as requests
    // come.
    let Service {
        bus: _bus,
        mut requests,
    } = service;
    while let Some(request) = requests.next().await {
        tracing::info!(?request, "asked over {INTERFACE}");
        // winit cannot raise a window on Wayland, nor hand the compositor
        // an activation token: the most it can do is ask for the user's
        // attention.
        window.request_user_attention(Some(UserAttentionType::Informational));
        if let Request::Open { uris } = request {
            for uri in uris {
                open(frame, uri);
            }
        }
    }
}

/// A link this rho-gui was started with or handed: asks the user to name
/// its host.
pub fn open(frame: Frame, uri: String) {
    if uri.starts_with(rho_iroh_auth::PAIRING_SCHEME) {
        frame.ask_host_name(uri);
    } else {
        tracing::warn!(%uri, "asked to open a URI that is no pairing link");
    }
}

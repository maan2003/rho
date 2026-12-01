//! Whether the user is at the device: the compositor says when no input
//! has reached any window for [`USER_IDLE`], and when input comes back
//! (`ext-idle-notify-v1`). Its own Wayland connection on its own thread,
//! so it neither needs nor waits on the window's. The window hears both
//! ([`rho_gui_frame::Frame::idled`], [`rho_gui_frame::Frame::resumed`]):
//! an answer that comes while the user is idle chimes, and coming back
//! after a cold return lands on the desk.

use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use futures::channel::mpsc::UnboundedSender;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

/// How long without input the user counts as idle (`window.Status
/// line`: an answer after it chimes on the thread in view too).
pub const USER_IDLE: Duration = Duration::from_secs(45);

/// What the compositor says of the user.
#[derive(Clone, Copy, Debug)]
pub enum Idle {
    /// No input has reached the device since then, by the wall clock,
    /// which runs on while the machine sleeps.
    Idled(SystemTime),
    /// Input came back.
    Resumed,
}

/// Sends what the compositor says on `told` for the rest of the process.
/// A compositor without idle notifications, or no Wayland, says nothing.
pub fn watch(told: UnboundedSender<Idle>) {
    let spawned = std::thread::Builder::new()
        .name("rho-gui idle".into())
        .spawn(move || {
            if let Err(error) = run(told) {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "the window does not know when the user is idle"
                );
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the window does not know when the user is idle");
    }
}

fn run(told: UnboundedSender<Idle>) -> Result<()> {
    let connection = Connection::connect_to_env().context("connect to the compositor")?;
    let (globals, mut queue) =
        registry_queue_init::<Watch>(&connection).context("list the compositor's globals")?;
    let handle = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).context("bind a seat")?;
    let notifier: ExtIdleNotifierV1 = globals
        .bind(&handle, 1..=1, ())
        .context("the compositor offers no ext_idle_notifier_v1")?;
    let timeout_ms = u32::try_from(USER_IDLE.as_millis()).expect("the idle timeout fits in u32");
    let _notification = notifier.get_idle_notification(timeout_ms, &seat, &handle, ());
    let mut watch = Watch { told };
    loop {
        queue
            .blocking_dispatch(&mut watch)
            .context("read the compositor")?;
    }
}

struct Watch {
    told: UnboundedSender<Idle>,
}

impl Dispatch<ExtIdleNotificationV1, ()> for Watch {
    fn event(
        watch: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let told = match event {
            // [`USER_IDLE`] after the last input.
            ext_idle_notification_v1::Event::Idled => Idle::Idled(SystemTime::now() - USER_IDLE),
            ext_idle_notification_v1::Event::Resumed => Idle::Resumed,
            _ => return,
        };
        let _ = watch.told.unbounded_send(told);
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Watch {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Watch: ignore wl_seat::WlSeat);
delegate_noop!(Watch: ExtIdleNotifierV1);

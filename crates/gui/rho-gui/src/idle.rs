//! Whether the user is at the device, for the action journal: the
//! compositor says when no input has reached any window for
//! [`USER_IDLE`], and when input comes back (`ext-idle-notify-v1`), as
//! rho-gui recorded it under gpui. Its own Wayland connection on its own
//! thread, so it neither needs nor waits on the window's. When input comes
//! back it also says how long the user was away, for the window to come
//! back on the desk after a cold return ([`rho_gui_frame::Frame::returned`]).

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use futures::channel::mpsc::UnboundedSender;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

/// How long without input the user counts as away.
pub const USER_IDLE: Duration = Duration::from_secs(60);

/// Records `UserIdle` and `UserResumed` for the rest of the process, and
/// sends how long the user was away on `returned` at each `UserResumed`. A
/// compositor without idle notifications, or no Wayland, records nothing.
pub fn watch(returned: UnboundedSender<Duration>) {
    let spawned = std::thread::Builder::new()
        .name("rho-gui idle".into())
        .spawn(move || {
            if let Err(error) = run(returned) {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "the journal records no idle time"
                );
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the journal records no idle time");
    }
}

fn run(returned: UnboundedSender<Duration>) -> Result<()> {
    let connection = Connection::connect_to_env().context("connect to the compositor")?;
    let (globals, mut queue) =
        registry_queue_init::<Idle>(&connection).context("list the compositor's globals")?;
    let handle = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).context("bind a seat")?;
    let notifier: ExtIdleNotifierV1 = globals
        .bind(&handle, 1..=1, ())
        .context("the compositor offers no ext_idle_notifier_v1")?;
    let timeout_ms = u32::try_from(USER_IDLE.as_millis()).expect("the idle timeout fits in u32");
    let _notification = notifier.get_idle_notification(timeout_ms, &seat, &handle, ());
    let mut idle = Idle {
        idled: None,
        returned,
    };
    loop {
        queue
            .blocking_dispatch(&mut idle)
            .context("read the compositor")?;
    }
}

struct Idle {
    /// When the compositor said the user went idle, [`USER_IDLE`] after
    /// their last input.
    idled: Option<Instant>,
    returned: UnboundedSender<Duration>,
}

impl Dispatch<ExtIdleNotificationV1, ()> for Idle {
    fn event(
        idle: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => {
                idle.idled = Some(Instant::now());
                rho_journal::record(rho_journal::Event::UserIdle {
                    timeout_s: USER_IDLE.as_secs(),
                });
            }
            ext_idle_notification_v1::Event::Resumed => {
                rho_journal::record(rho_journal::Event::UserResumed);
                if let Some(idled) = idle.idled.take() {
                    let _ = idle.returned.unbounded_send(USER_IDLE + idled.elapsed());
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Idle {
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

delegate_noop!(Idle: ignore wl_seat::WlSeat);
delegate_noop!(Idle: ExtIdleNotifierV1);

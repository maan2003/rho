//! A Wayland client in Chrome's place: what the window copies reaches the
//! session, what the session offers is pasted, and what is composed is
//! committed to the focused text input.

use std::io::{Read as _, Write as _};
use std::os::fd::AsFd as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rho_browser_wayland::{BrowserCompositor, BrowserEvent, BrowserRenderConfig, Composed};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3, zwp_text_input_v3,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

const TEXT: &str = "text/plain;charset=utf-8";

#[derive(Default)]
struct Chrome {
    entered: Option<u32>,
    offers: Vec<(wl_data_offer::WlDataOffer, Vec<String>)>,
    selection: Option<wl_data_offer::WlDataOffer>,
    copy: Option<&'static str>,
    text_entered: bool,
    committed: Vec<String>,
    preedit: Vec<Option<String>>,
    done: u32,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Chrome {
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

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Chrome {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Enter { serial, .. } = event {
            state.entered = Some(serial);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Chrome {
    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => state.offers.push((id, Vec::new())),
            wl_data_device::Event::Selection { id } => state.selection = id,
            _ => {}
        }
    }

    event_created_child!(Chrome, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for Chrome {
    fn event(
        state: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event
            && let Some((_, types)) = state.offers.iter_mut().find(|(known, _)| known == offer)
        {
            types.push(mime_type);
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Chrome {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_source::Event::Send { mime_type, fd } = event {
            assert_eq!(mime_type, TEXT);
            std::fs::File::from(fd)
                .write_all(state.copy.expect("a copy was made").as_bytes())
                .unwrap();
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for Chrome {
    fn event(
        state: &mut Self,
        _: &zwp_text_input_v3::ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => state.text_entered = true,
            zwp_text_input_v3::Event::Leave { .. } => state.text_entered = false,
            zwp_text_input_v3::Event::CommitString { text } => {
                state.committed.push(text.unwrap_or_default())
            }
            zwp_text_input_v3::Event::PreeditString { text, .. } => state.preedit.push(text),
            zwp_text_input_v3::Event::Done { serial } => state.done = serial,
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Chrome {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Chrome {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

delegate_noop!(Chrome: ignore wl_seat::WlSeat);
delegate_noop!(Chrome: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(Chrome: wl_compositor::WlCompositor);
delegate_noop!(Chrome: ignore wl_surface::WlSurface);
delegate_noop!(Chrome: wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(Chrome: zwp_text_input_manager_v3::ZwpTextInputManagerV3);

/// Dispatches until `done` holds of the client, or fails the test.
fn until(
    queue: &mut EventQueue<Chrome>,
    chrome: &mut Chrome,
    what: &str,
    done: impl Fn(&Chrome) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(chrome) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        queue.roundtrip(chrome).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_page_shares_the_windows_clipboard_and_takes_composed_text() {
    let compositor = BrowserCompositor::<u32>::launch(BrowserRenderConfig::SoftwareShm).unwrap();
    let session = compositor.open(1, (200, 100)).unwrap();
    let events = session.events();
    let (copies, copied) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(event) = futures_lite::future::block_on(events.recv()) {
            if let BrowserEvent::Copied(text) = event {
                let _ = copies.send(text);
            }
        }
    });

    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("a Wayland runtime dir");
    let socket = std::os::unix::net::UnixStream::connect(
        std::path::Path::new(&runtime).join(compositor.socket_name()),
    )
    .unwrap();
    let connection = Connection::from_socket(socket).unwrap();
    let (globals, mut queue) = registry_queue_init::<Chrome>(&connection).unwrap();
    let qh = queue.handle();
    let mut chrome = Chrome::default();

    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).unwrap();
    seat.get_keyboard(&qh, ());
    let devices: wl_data_device_manager::WlDataDeviceManager =
        globals.bind(&qh, 1..=3, ()).unwrap();
    let device = devices.get_data_device(&seat, &qh, ());
    let inputs: zwp_text_input_manager_v3::ZwpTextInputManagerV3 =
        globals.bind(&qh, 1..=1, ()).unwrap();
    let input = inputs.get_text_input(&seat, &qh, ());
    let surfaces: wl_compositor::WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
    let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let surface = surfaces.create_surface(&qh, ());
    let xdg = shell.get_xdg_surface(&surface, &qh, ());
    xdg.get_toplevel(&qh, ());
    surface.commit();
    until(&mut queue, &mut chrome, "the keyboard", |chrome| {
        chrome.entered.is_some() && chrome.text_entered
    });

    // The window's clipboard, offered, is what Chrome pastes.
    session.offer_clipboard(Arc::from("from the window ✓"));
    until(&mut queue, &mut chrome, "the offer", |chrome| {
        chrome.selection.is_some()
    });
    let offer = chrome.selection.clone().unwrap();
    let types = &chrome
        .offers
        .iter()
        .find(|(known, _)| *known == offer)
        .unwrap()
        .1;
    assert!(types.iter().any(|kind| kind == TEXT), "offered {types:?}");
    let (mut read, write) = std::io::pipe().unwrap();
    offer.receive(TEXT.into(), write.as_fd());
    drop(write);
    connection.flush().unwrap();
    let mut pasted = String::new();
    read.read_to_string(&mut pasted).unwrap();
    assert_eq!(pasted, "from the window ✓");

    // What Chrome copies reaches the session.
    chrome.copy = Some("from the page ✓");
    let source = devices.create_data_source(&qh, ());
    source.offer(TEXT.into());
    device.set_selection(Some(&source), chrome.entered.unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    let copy = loop {
        assert!(Instant::now() < deadline, "timed out waiting for the copy");
        queue.roundtrip(&mut chrome).unwrap();
        if let Ok(text) = copied.recv_timeout(Duration::from_millis(5)) {
            break text;
        }
    };
    assert_eq!(&*copy, "from the page ✓");

    // Composed text goes only to an enabled text input.
    session.compose(Composed::Commit("lost".into()));
    queue.roundtrip(&mut chrome).unwrap();
    input.enable();
    input.commit();
    queue.roundtrip(&mut chrome).unwrap();
    session.compose(Composed::Preedit {
        text: "か".into(),
        cursor: Some((0, 3)),
    });
    session.compose(Composed::Commit("漢".into()));
    until(&mut queue, &mut chrome, "the commit", |chrome| {
        !chrome.committed.is_empty()
    });
    assert_eq!(chrome.committed, ["漢"]);
    assert_eq!(chrome.preedit.first(), Some(&Some("か".to_owned())));
    assert_eq!(
        chrome.done, 1,
        "done carries the count of the input's commits"
    );
}

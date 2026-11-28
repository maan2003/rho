//! The desk in a window of its own, over the mail of real hosts.
//!
//! `cargo run -p rho-gui2-desk --example harness -- --attach
//! lab=local:/run/user/1000/rho` opens the desk on a fresh database, with
//! the threads of the attached hosts dealt as cards. The threads open as a
//! bare page: the thread screen is chat's, not the desk's.

use std::rc::Rc;
use std::sync::Arc;

use clap::Parser;
use dioxus_native::prelude::*;
use dioxus_native::{Config, LogicalSize, WindowAttributes};
use futures::StreamExt as _;
use rho_agent_hosts::{HostId, HostSpec, HostStream, Link};
use rho_chat::ThreadId;
use rho_chat::mailbox::Mailbox;
use rho_chat::stream::MailEvent;
use rho_dealer::{Claim, Marks};
use rho_gui2_frame::{
    Address, Behaviour, CardHere, DESK, Frame, FrameView, ScreenProps, Start, System,
    use_frame_root, use_screen,
};

#[derive(Parser)]
struct Args {
    /// A host, as `<name>=<target>` (see rho-gui2 --attach). Repeatable.
    #[arg(long, value_name = "NAME=TARGET")]
    attach: Vec<String>,
}

/// The mail, enough to deal its threads: their claims, and a page for each.
#[derive(Clone, Copy)]
struct Mail {
    mailbox: Signal<Option<Mailbox>>,
}

struct MailSystem {
    mail: Mail,
}

thread_local! {
    static START: std::cell::RefCell<Option<(Start, Mailbox, futures::channel::mpsc::UnboundedReceiver<MailEvent>)>> =
        const { std::cell::RefCell::new(None) };
    static MAIL: std::cell::RefCell<Option<(Mailbox, futures::channel::mpsc::UnboundedReceiver<MailEvent>)>> =
        const { std::cell::RefCell::new(None) };
}

fn mail(_frame: Frame) -> Rc<dyn System> {
    let (mailbox, mut events) = MAIL
        .with(|mail| mail.borrow_mut().take())
        .expect("main opens the mail");
    let mail = Mail {
        mailbox: Signal::new(Some(mailbox)),
    };
    provide_context(mail);
    spawn(async move {
        let mut mailbox = mail.mailbox;
        while let Some(event) = events.next().await {
            // What came together is taken in together, so the desk ranks
            // the hand once for it.
            let mut heard = vec![event];
            while let Ok(event) = events.try_recv() {
                heard.push(event);
            }
            let mut mailbox = mailbox.write();
            let Some(mailbox) = mailbox.as_mut() else {
                continue;
            };
            for event in heard {
                // Replies are chat's: nothing here posts, so nothing is
                // delivered.
                let _ = mailbox.heard(event);
            }
        }
    });
    Rc::new(MailSystem { mail })
}

impl System for MailSystem {
    fn kinds(&self) -> &'static [&'static str] {
        &[ThreadId::KIND]
    }

    fn screen(&self, _: &Address) -> Option<Component<ScreenProps>> {
        Some(ThreadPage)
    }

    fn title(&self, address: &Address) -> Option<String> {
        let mailbox = self.mail.mailbox.peek();
        let claims = mailbox
            .as_ref()?
            .claims(&Marks::default(), jiff::Timestamp::now());
        claims
            .into_iter()
            .find(|claim| &claim.address == address)
            .map(|claim| claim.title)
    }

    fn streams(&self, host: HostId, name: &str, link: &Link) -> Vec<Arc<dyn HostStream>> {
        let mut mailbox = self.mail.mailbox;
        mailbox
            .write()
            .as_mut()
            .map(|mailbox| mailbox.streams(host, name, link))
            .unwrap_or_default()
    }

    fn claims(&self, marks: &Marks, now: jiff::Timestamp) -> Vec<Claim> {
        self.mail
            .mailbox
            .read()
            .as_ref()
            .map(|mailbox| mailbox.claims(marks, now))
            .unwrap_or_default()
    }
}

/// A thread as a bare page: what its card says.
#[component]
fn ThreadPage(props: ScreenProps) -> Element {
    use_screen(|| Behaviour::new().card(|| CardHere::Itself));
    let mail = use_context::<Mail>();
    let frame = rho_gui2_frame::use_frame();
    let address = props.address.clone();
    let claim = use_memo(move || {
        let attention = frame.attention();
        let attention = attention.read();
        mail.mailbox
            .read()
            .as_ref()
            .and_then(|mailbox| {
                mailbox
                    .claims(&attention.marks, jiff::Timestamp::now())
                    .into_iter()
                    .find(|claim| claim.address == address)
            })
            .map(|claim| (claim.context, claim.title))
    });
    let (context, title) = claim().unwrap_or_default();
    rsx! {
        div { style: "padding: 2ch; color: var(--fg);",
            div { style: "color: var(--quiet);", "{context}" }
            div { "{title}" }
            div { style: "color: var(--quiet); margin-top: 1em;", "{props.address}" }
        }
    }
}

fn app() -> Element {
    use_frame_root(|| {
        START
            .with(|start| start.borrow_mut().take())
            .map(|(start, mailbox, events)| {
                MAIL.with(|mail| *mail.borrow_mut() = Some((mailbox, events)));
                start
            })
            .expect("main sets it")
    });
    rsx! { FrameView {} }
}

fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .try_init();
    let args = Args::parse();
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _entered = runtime.enter();
    // A database of its own: the harness's verdicts are not the user's.
    let state = std::env::temp_dir().join(format!("rho-gui2-desk-harness-{}", std::process::id()));
    std::fs::create_dir_all(&state)?;
    let db = rho_db::client::open_shared(&state)?;
    rho_agent_hosts::fido::init(db.clone());
    let hosts = args
        .attach
        .iter()
        .map(|host| {
            HostSpec::parse(host, "rho")
                .map_err(|error| anyhow::anyhow!("--attach {host}: {error}"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let (mailbox, events) = Mailbox::open(db.clone())?;
    let start = Start {
        db,
        runtime: runtime.handle().clone(),
        systems: vec![rho_gui2_desk::make, mail],
        hosts,
        first: Address::new(DESK, ""),
        font: rho_gui2_frame::Font {
            family: "Rho Font".into(),
            weight: 400,
        },
    };
    START.with(|slot| *slot.borrow_mut() = Some((start, mailbox, events)));
    let window = WindowAttributes::default()
        .with_title("rho desk")
        .with_surface_size(LogicalSize::new(1280.0, 832.0));
    dioxus_native::launch_cfg(
        app,
        Vec::new(),
        vec![Box::new(Config::new().with_window_attributes(window))],
    );
    rho_agent_hosts::connection::close();
    drop(runtime);
    Ok(())
}

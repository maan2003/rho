//! The files agents' messages name as images, read on the hosts their
//! agents run on ([`rho_gui_content::images`]).

use dioxus_native::prelude::*;
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use rho_agent_hosts::protocol::ReadAgentImage;
use rho_chat::mailbox::Mailbox;
use rho_gui_content::{AgentImage, Images, ReadImage};
use rho_gui_frame::Frame;

type Done = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

/// Asks the window's thread, which holds the mail and so the hosts' links.
struct Asks(UnboundedSender<(AgentImage, Done)>);

impl ReadImage for Asks {
    fn read(&self, image: AgentImage, done: Done) {
        if let Err(refused) = self.0.unbounded_send((image, done)) {
            let (_, done) = refused.into_inner();
            done(Err("the window is closing".into()));
        }
    }
}

/// Has `images` read each file on its message's host, while the window
/// runs. A host not attached now reads nothing: `lab away`.
pub(crate) fn read_on_hosts(frame: Frame, mailbox: Signal<Mailbox>, images: &Images) {
    let (asks, mut asked) = unbounded();
    images.read_with(Asks(asks));
    spawn(async move {
        while let Some((image, done)) = asked.next().await {
            let AgentImage { message, path } = image;
            let call = ReadAgentImage {
                agent: message.agent,
                path,
            };
            let answer = {
                let mailbox = mailbox.peek();
                mailbox
                    .call(message.host, call)
                    .ok_or_else(|| format!("{} away", mailbox.host_name(message.host)))
            };
            match answer {
                Ok(answer) => {
                    frame.runtime().spawn(async move {
                        done(answer.await.map_err(|error| format!("{error:#}")));
                    });
                }
                Err(away) => done(Err(away)),
            }
        }
    });
}

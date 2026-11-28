//! The window's hold on the mail and the hosts it comes from.

use rho_agent_hosts::connection::ConnEvent;
use rho_agent_hosts::hosts::{HostStatus, Hosts};
use rho_agent_hosts::{HostEvent, HostSpec};
use rho_chat::mailbox::Mailbox;

pub struct Shell {
    pub mailbox: Mailbox,
    hosts: Hosts,
}

impl Shell {
    pub fn new(mailbox: Mailbox, hosts: Hosts) -> Self {
        Self { mailbox, hosts }
    }

    /// Dials `spec`'s host, with the mail session as its stream. A machine
    /// named twice is attached once, under the first name.
    pub fn attach(&mut self, spec: HostSpec, runtime: &tokio::runtime::Handle) {
        if self.hosts.by_key(&spec.target.key()).is_some() {
            tracing::warn!(host = %spec.name, "this machine is already attached; skipped");
            return;
        }
        let name = spec.name.clone();
        let mailbox = &mut self.mailbox;
        self.hosts.attach(
            spec.name,
            spec.target,
            |host, link| mailbox.streams(host, &name, &link),
            runtime,
        );
    }

    pub fn host_event(&mut self, HostEvent { host, event }: HostEvent) {
        let status = match event {
            ConnEvent::Ready | ConnEvent::Recovered => HostStatus::Online,
            ConnEvent::Many(events) => {
                for event in events {
                    self.host_event(HostEvent { host, event });
                }
                return;
            }
            ConnEvent::ServerError(message) => {
                tracing::warn!(%host, %message, "the host reported an error");
                return;
            }
            ConnEvent::Recovering(elapsed) => HostStatus::Recovering(elapsed),
            ConnEvent::Disconnected(reason) => HostStatus::Disconnected(reason),
            ConnEvent::Unenrolled { command } => HostStatus::Unenrolled(command),
        };
        self.hosts.set_status(host, status);
    }

    /// Each host and how it is, in the words rho-gui uses.
    pub fn status_line(&self) -> String {
        if self.hosts.is_empty() {
            return "no host attached · start with --attach name=local".to_owned();
        }
        self.hosts
            .iter()
            .map(|host| {
                let words = match &host.status {
                    HostStatus::Online => "online".to_owned(),
                    HostStatus::Connecting => "connecting".to_owned(),
                    HostStatus::Recovering(_) => "away · reconnecting".to_owned(),
                    HostStatus::Disconnected(reason) => format!("away · {reason}"),
                    HostStatus::Unenrolled(command) => {
                        format!("needs you · enroll this device on the host: {command}")
                    }
                };
                format!("{} {words}", host.name)
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// The attached set, for the next start.
    pub fn specs(&self) -> Vec<HostSpec> {
        self.hosts
            .iter()
            .map(|host| HostSpec {
                name: host.name.clone(),
                target: host.target.clone(),
            })
            .collect()
    }
}

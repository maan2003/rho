//! The machines this client can reach.
//!
//! One connection per attached agent host, the handshake that brings it up, and
//! the streams it carries. How the connection fares reports to one reader
//! ([`HostSink`]); every long-lived stream belongs to a client that hands
//! the host a [`HostStream`] to run, the agents client's, the desk's, the
//! desktops' and the main-push leases' ([`main_pushes`]) among them. The crate
//! holds no agent state, no desk state and no window state: what it knows is
//! which machines exist, whether they are answering, and how to reach one of
//! them.
//!
//! [`protocol`] is what a client and a host say about the machine itself;
//! the host uses it alone, without the `client` feature.

pub mod protocol;

#[cfg(feature = "client")]
pub mod connection;
#[cfg(feature = "client")]
pub mod fido;
#[cfg(feature = "client")]
pub mod hosts;
#[cfg(feature = "client")]
pub mod main_pushes;
#[cfg(feature = "client")]
pub mod saved;

#[cfg(feature = "client")]
pub use connection::{ConnEvent, Connection, HostEvent, Link, spawn};

/// How a stream reaches its host: another Unix connection, or another
/// bi-stream on the host's authenticated iroh connection.
#[cfg(feature = "client")]
pub type Dialer = rho_rpc::Dialer;

/// A host in this process, as a test sees it: every stream opened to the
/// host, far end first, for the test to answer as the host would.
#[cfg(feature = "client")]
pub type InProcessHost = tokio::sync::mpsc::UnboundedReceiver<rho_rpc::Stream>;

#[cfg(feature = "client")]
pub use hosts::{Host, HostStatus, Hosts};

/// Which attached agent host. Assigned in attachment order; agent ids are
/// already unique across machines, so this says which socket a command goes
/// down rather than telling two things apart.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostId(pub u32);

#[cfg(feature = "client")]
impl std::fmt::Display for HostId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "host{}", self.0)
    }
}

/// How to reach the agent host. Deliberately holds no client-local paths
/// beyond a local host's runtime directory: this client's own cwd and home
/// mean nothing to the agent host and must never leak into agent working
/// directories.
#[cfg(feature = "client")]
#[derive(Clone)]
pub enum AttachTarget {
    /// A host on this machine, by its runtime directory: its id is read
    /// from there at each dial, and the connection goes over its IPC
    /// socket, which is what has it trust this client.
    Local { runtime_dir: std::path::PathBuf },
    Iroh {
        endpoint_id: iroh::EndpointId,
        routing_id: Option<iroh::RelayId>,
        access: IrohAccess,
    },
}

/// Which machine a host is, the same however it is reached and on every
/// client: its post-quantum ML-DSA-65 endpoint id, or `local:<runtime dir>`
/// for a local one. Its name is only what this client calls it.
#[cfg(feature = "client")]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostKey(String);

#[cfg(feature = "client")]
impl HostKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(feature = "client")]
impl AttachTarget {
    pub fn key(&self) -> HostKey {
        match self {
            Self::Local { runtime_dir } => HostKey(format!("local:{}", runtime_dir.display())),
            Self::Iroh { endpoint_id, .. } => HostKey(endpoint_id.to_z32()),
        }
    }

    /// The host's identity before it answers: what it published, for a
    /// local one, and `None` when no host has run there yet.
    pub fn endpoint(&self) -> Option<rho_agent_types::EndpointId> {
        let id = match self {
            Self::Local { runtime_dir } => {
                let paths = rho_rpc::protocol::RuntimePaths::new(Some(runtime_dir)).ok()?;
                rho_rpc::local_host(&paths).ok()?
            }
            Self::Iroh { endpoint_id, .. } => *endpoint_id,
        };
        Some(rho_agent_types::EndpointId(*id.as_bytes()))
    }

    /// How the host reads in chrome and error text.
    pub fn describe(&self) -> String {
        match self {
            Self::Local { runtime_dir } => runtime_dir.display().to_string(),
            Self::Iroh {
                access: IrohAccess::Ssh {
                    ssh_destination, ..
                },
                ..
            } => format!("iroh via {ssh_destination}"),
            Self::Iroh {
                access: IrohAccess::Fido | IrohAccess::Link { .. },
                ..
            } => "iroh via security key".to_owned(),
        }
    }
}

/// How the remote endpoint learns to trust this client's iroh identity.
#[cfg(feature = "client")]
#[derive(Clone)]
pub enum IrohAccess {
    Ssh {
        ssh_destination: String,
        remote_rho: String,
    },
    Fido,
    /// [`IrohAccess::Fido`] from a pairing link: the key in it has the host
    /// trust this identity, once, and after that the identity is enough.
    Link {
        key: rho_iroh_auth::PairingKey,
    },
}

/// One agent host to attach: the short name it is known by in this client, and
/// how to reach it.
#[cfg(feature = "client")]
#[derive(Clone)]
pub struct HostSpec {
    pub name: String,
    pub target: AttachTarget,
}

#[cfg(feature = "client")]
impl HostSpec {
    /// Parses the one-line host form used both on the command line and in
    /// the attach prompt: `<name>=local[:<runtime-dir>]` for a host on this
    /// machine, `<name>=iroh:<endpoint-id>[@<ssh-destination>]`, or
    /// `<name>=rho://…` for a pairing link.
    pub fn parse(text: &str, remote_rho: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.starts_with(rho_iroh_auth::PAIRING_SCHEME) {
            return Err("a pairing link needs a name: <name>=rho://…".to_owned());
        }
        let link = text
            .split_once('=')
            .filter(|(_, link)| link.starts_with(rho_iroh_auth::PAIRING_SCHEME));
        if let Some((name, link)) = link {
            let link = link.parse::<rho_iroh_auth::PairingLink>()?;
            if name.is_empty() {
                return Err("host name is empty".to_owned());
            }
            return Ok(Self {
                name: name.to_owned(),
                target: AttachTarget::Iroh {
                    endpoint_id: link.endpoint_id,
                    routing_id: link.routing_id,
                    access: IrohAccess::Link { key: link.key },
                },
            });
        }
        let (name, target) = text.trim().split_once('=').ok_or(
            "expected <name>=local[:<runtime-dir>] or <name>=iroh:<endpoint-id>[.<route-id>][@<ssh-dest>]",
        )?;
        if name.is_empty() {
            return Err("host name is empty".to_owned());
        }
        let local = match target {
            "local" => Some(None),
            _ => target
                .strip_prefix("local:")
                .map(|directory| Some(std::path::PathBuf::from(directory))),
        };
        if let Some(directory) = local {
            let runtime_dir = rho_rpc::protocol::RuntimePaths::new(directory)
                .map_err(|error| error.to_string())?
                .directory()
                .to_owned();
            return Ok(Self {
                name: name.to_owned(),
                target: AttachTarget::Local { runtime_dir },
            });
        }
        let target = match target.split_once(':') {
            Some(("iroh", rest)) => {
                let (ids, access) = match rest.split_once('@') {
                    Some((id, destination)) => (
                        id,
                        IrohAccess::Ssh {
                            ssh_destination: destination.to_owned(),
                            remote_rho: remote_rho.to_owned(),
                        },
                    ),
                    None => (rest, IrohAccess::Fido),
                };
                let (endpoint_str, routing_str) = match ids.split_once('.') {
                    Some((ep, route)) => (ep, Some(route)),
                    None => (ids, None),
                };
                // The one text form rho gives an endpoint id (52 z-base-32 symbols).
                let endpoint_id: rho_agent_types::EndpointId = endpoint_str
                    .parse()
                    .map_err(|error| format!("invalid iroh endpoint id: {error}"))?;
                let routing_id = routing_str
                    .map(|s| {
                        iroh::RelayId::from_z32(s)
                            .map_err(|error| format!("invalid relay route id: {error}"))
                    })
                    .transpose()?;
                AttachTarget::Iroh {
                    endpoint_id: iroh::EndpointId::from_bytes(&endpoint_id.0),
                    routing_id,
                    access,
                }
            }
            _ => return Err(format!("unknown host target scheme in `{target}`")),
        };
        Ok(Self {
            name: name.to_owned(),
            target,
        })
    }
}

/// Nobody is listening any more: the reader this sink writes to is gone,
/// and every event after this one would go the same way.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SinkClosed;

#[cfg(feature = "client")]
impl std::fmt::Display for SinkClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("nothing is listening for this host's events")
    }
}

#[cfg(feature = "client")]
impl std::error::Error for SinkClosed {}

/// Where a host's events go. The crate does not know what a reader makes of
/// them, only that one is listening: this is what keeps the connection from
/// depending on the crates that consume it.
#[cfg(feature = "client")]
pub trait HostSink: Send + Sync + 'static {
    fn send(&self, event: HostEvent) -> Result<(), SinkClosed>;
    /// Whether the reader has gone. A connection that finds nobody
    /// listening stops rather than dialling again for nothing.
    fn is_closed(&self) -> bool;
}

/// A channel is a sink: its receiver is the reader.
#[cfg(feature = "client")]
impl HostSink for futures::channel::mpsc::UnboundedSender<HostEvent> {
    fn send(&self, event: HostEvent) -> Result<(), SinkClosed> {
        self.unbounded_send(event).map_err(|_| SinkClosed)
    }

    fn is_closed(&self) -> bool {
        futures::channel::mpsc::UnboundedSender::is_closed(self)
    }
}

/// A stream a client keeps to one host. It opens once the host is ready and
/// lasts the connection, and on the next one every stream opens again. One
/// that ends while the connection is up opens again alone, after a wait
/// that grows while it keeps ending: its fault is its own, and takes no
/// other stream down.
#[cfg(feature = "client")]
pub trait HostStream: Send + Sync + 'static {
    /// What the stream is called when it is why a connection went.
    fn name(&self) -> &'static str;

    /// The stream for one connection, from its dial to its end.
    fn run(&self, dialer: Dialer) -> futures::future::BoxFuture<'static, anyhow::Result<()>>;
}

/// A sink with no reader: for a `Hosts` that stands in a test for the
/// shape of an attachment, where nothing dials and nothing listens.
#[cfg(feature = "test-support")]
pub struct DroppedSink;

#[cfg(feature = "test-support")]
impl HostSink for DroppedSink {
    fn send(&self, _event: HostEvent) -> Result<(), SinkClosed> {
        Ok(())
    }

    fn is_closed(&self) -> bool {
        false
    }
}

#[cfg(all(test, feature = "client"))]
mod parse_tests {
    use super::*;

    #[test]
    fn iroh_access_forms_keep_the_same_endpoint() {
        let secret = iroh::SecretKey::from([7; 32]);
        let id = secret.public();
        let route = secret.derive_routing_key().public();
        let z32 = id.to_z32();
        let route_z32 = route.to_z32();
        assert!(
            HostSpec::parse(&format!("fern=iroh:{id}"), "/opt/rho").is_err(),
            "hex"
        );
        let direct = HostSpec::parse(&format!("fern=iroh:{z32}"), "/opt/rho").unwrap();
        assert!(matches!(
            direct.target,
            AttachTarget::Iroh {
                endpoint_id,
                routing_id: None,
                access: IrohAccess::Fido,
            } if endpoint_id == id
        ));
        let fido = HostSpec::parse(&format!("fern=iroh:{z32}.{route_z32}"), "/opt/rho").unwrap();
        assert_eq!(fido.name, "fern");
        assert!(matches!(
            fido.target,
            AttachTarget::Iroh {
                endpoint_id,
                routing_id: Some(r),
                access: IrohAccess::Fido,
            } if endpoint_id == id && r == route
        ));
        let key = "ab".repeat(32);
        let link =
            HostSpec::parse(&format!("phone=rho://{z32}?route={route_z32}&key={key}"), "rho")
                .unwrap();
        assert_eq!(link.name, "phone");
        assert!(matches!(
            &link.target,
            AttachTarget::Iroh {
                endpoint_id,
                routing_id: Some(r),
                access: IrohAccess::Link { key: shown },
            } if *endpoint_id == id && *r == route && shown.to_string() == key
        ));
        // The client names the host, never the link.
        assert!(HostSpec::parse(&format!("rho://{z32}?route={route_z32}&key={key}"), "rho").is_err());
        assert!(HostSpec::parse(&format!("=rho://{z32}?route={route_z32}&key={key}"), "rho").is_err());
        let local = HostSpec::parse("here=local:/run/user/7/rho", "rho").unwrap();
        assert!(
            matches!(&local.target, AttachTarget::Local { runtime_dir } if runtime_dir == std::path::Path::new("/run/user/7/rho"))
        );
        let ssh =
            HostSpec::parse(&format!("fern=iroh:{z32}.{route_z32}@other-host"), "/opt/rho").unwrap();
        assert!(matches!(
            ssh.target,
            AttachTarget::Iroh {
                endpoint_id,
                routing_id: Some(r),
                access: IrohAccess::Ssh { ssh_destination, remote_rho },
            } if endpoint_id == id && r == route && ssh_destination == "other-host" && remote_rho == "/opt/rho"
        ));
    }
}

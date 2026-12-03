//! The machine itself, [`rho_rpc::protocol::Protocol::Host`]: what it knows
//! of main pushes, and one-shot administration ([`rho_rpc::protocol::Call`]).

use senax_encoder::{Decode, Encode, Pack, Unpack};

/// What a host stream is for.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub enum Open {
    /// One [`rho_rpc::protocol::Call`], answered with one
    /// [`rho_rpc::protocol::Answer`]; then the stream closes.
    Request(Request),
    /// What the host knows of main pushes (`product/agents.md`, `flow
    /// Allow main pushes`): a [`MainPushes`] at once, and again each time
    /// it changes, for as long as the stream is open.
    MainPushes,
}

rho_rpc::calls! {
    /// Every call the machine answers, as it goes on the wire.
    pub enum Request {
        /// Answered with whether a GitHub PAT is available.
        GitTransportPolicy(GitTransportPolicy) -> bool;
        /// The user's `allow main pushes`. Refused on a connection from
        /// this machine, where the agents' own tools connect.
        AllowMainPushes(AllowMainPushes) -> ();
        /// The user's `revoke main pushes`. Answered with whether a lease
        /// was there to end.
        RevokeMainPushes(RevokeMainPushes) -> bool;
        /// Answered with where the snapshot was stored.
        GuiTelemetryUpload(GuiTelemetryUpload) -> String, priority None;
        PlatformSecretsSet(PlatformSecretsSet) -> PlatformStatus;
        /// Answered with the enrolled client's endpoint id.
        IrohApprove(IrohApprove) -> String;
        IrohTrustInMemory(IrohTrustInMemory) -> ();
        /// Answered with the revoked endpoint id.
        IrohRevoke(IrohRevoke) -> String;
        /// Answered with every device the host trusts for good.
        IrohDevices(IrohDevices) -> Vec<IrohDevice>;
        /// The calling device says what it is called. Answered with whether
        /// the host keeps it: only for a device it trusts for good.
        NameDevice(NameDevice) -> bool;
        /// Answered with a `rho://` pairing link, good for one client for
        /// ten minutes.
        IrohPair(IrohPair) -> String;
        /// Answered with where the copy is, in a directory of its own
        /// beside the database; the copy is the caller's to delete.
        Snapshot(Snapshot) -> camino::Utf8PathBuf;
        /// Answered with the ids of the savepoints dropped.
        ForgetSavepoints(ForgetSavepoints) -> Vec<u64>;
        /// Bytes before and after compaction of the open host database.
        CompactDatabase(CompactDatabase) -> (u64, u64);
        /// Answered with a file holding the report, in a directory of its
        /// own beside the database; it is the caller's to delete. A report
        /// can outgrow a frame.
        DebugReport(DebugReport) -> camino::Utf8PathBuf;
        GccpList(GccpList) -> GccpState;
        GccpApprove(GccpApprove) -> ();
        GccpRemove(GccpRemove) -> ();
        /// Answered with the file at `path` as the agent sees it: an image
        /// drawn again as a PNG by the host, or a TTF or OTF font as it is.
        /// Refused on a connection from this machine that the host does not
        /// trust for good.
        ReadAgentImage(ReadAgentImage) -> Vec<u8>, priority None;
    }
}

impl rho_rpc::protocol::ProtocolOpen for Open {
    const PROTOCOL: rho_rpc::protocol::Protocol = rho_rpc::protocol::Protocol::Host;

    fn debug_reply(&self, frame: &[u8]) -> Option<String> {
        match self {
            Self::Request(request) => Some(request.debug_answer(frame)),
            Self::MainPushes => None,
        }
    }
}

/// Whether the host's Git remote helper can reach `host`: only GitHub,
/// through Octo with the host's token.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GitTransportPolicy {
    pub host: String,
}

/// What the host says when a protected-ref mutation finds no lease: a
/// `main` or `master` push, a tag push, or a pull request merge.
pub const MAIN_PUSH_REFUSED: &str = "main push needs allow main pushes";

/// A GitHub repository, `owner/name`, as the host's Octo reaches it.
/// GitHub names are case-insensitive, so it is kept in lowercase; a
/// trailing `.git` is not part of it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Repo(String);

impl Repo {
    /// `owner/name`, or why the text is not one.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let text = text.strip_suffix(".git").unwrap_or(text);
        let valid = |part: &str| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        };
        match text.split_once('/') {
            Some((owner, name)) if valid(owner) && valid(name) => {
                Ok(Self(text.to_ascii_lowercase()))
            }
            _ => Err(format!("not a GitHub repository (owner/name): {text:?}")),
        }
    }

    /// The GitHub repository a clone address names, however it is
    /// written: scp-like, over ssh or https, with or without a user, a
    /// port, `.git` or a trailing slash (`git@github.com:Acme/rho.git`,
    /// `https://github.com/acme/rho`). `None` for one elsewhere, or a path.
    pub fn on_github(address: &str) -> Option<Self> {
        let address = address.trim().trim_end_matches('/');
        let (authority, path) = match address.split_once("://") {
            Some((_, rest)) => rest.split_once('/')?,
            None => address
                .split_once(':')
                .filter(|(authority, _)| !authority.contains('/'))?,
        };
        let host = authority.rsplit('@').next().unwrap_or(authority);
        let host = host.split(':').next().unwrap_or(host);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        Self::parse(path.trim_matches('/')).ok()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Its name without its owner: `rho` of `acme/rho`.
    pub fn name(&self) -> &str {
        self.0.split_once('/').map_or(&self.0, |(_, name)| name)
    }
}

impl std::fmt::Display for Repo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl senax_encoder::Encoder for Repo {
    fn encode(&self, writer: &mut bytes::BytesMut) -> senax_encoder::Result<()> {
        senax_encoder::Encoder::encode(&self.0, writer)
    }

    fn is_default(&self) -> bool {
        false
    }
}

impl senax_encoder::Decoder for Repo {
    fn decode(reader: &mut impl bytes::Buf) -> senax_encoder::Result<Self> {
        Self::parse(&<String as senax_encoder::Decoder>::decode(reader)?)
            .map_err(senax_encoder::EncoderError::Decode)
    }
}

impl senax_encoder::Packer for Repo {
    fn pack(&self, writer: &mut bytes::BytesMut) -> senax_encoder::Result<()> {
        senax_encoder::Packer::pack(&self.0, writer)
    }
}

impl senax_encoder::Unpacker for Repo {
    fn unpack(reader: &mut impl bytes::Buf) -> senax_encoder::Result<Self> {
        Self::parse(&<String as senax_encoder::Unpacker>::unpack(reader)?)
            .map_err(senax_encoder::EncoderError::Decode)
    }
}

/// Lets the agents of `workset` push `main`, `master` and tags of `repo`,
/// and merge its pull requests, for `lasts_ms` milliseconds from when the
/// host grants it, on the host's clock, which the window's need not
/// agree with. A later grant replaces an earlier one, shorter or longer.
/// The grant is said in `asked`'s thread, else in the thread of the agent
/// it answers.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct AllowMainPushes {
    pub workset: rho_agent_types::WorksetId,
    pub repo: Repo,
    pub lasts_ms: u64,
    pub asked: Option<AskedIn>,
}

/// The thread `allow main pushes` ran in, which meets the workset's
/// agents, and the card there the grant answers, as far as the user saw
/// it: the grant settles it as a reply does.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct AskedIn {
    pub thread: rho_agent_types::MessageId,
    pub settles: Option<rho_agent_types::MessageVersion>,
}

/// An image or font an agent's words show by a path, not attached
/// (`chat.Mock`'s `<img>` and `@font-face`): `path` as `agent` sees it,
/// absolute or relative to its directory. A URL is refused.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct ReadAgentImage {
    pub agent: rho_agent_types::AgentId,
    pub path: String,
}

/// Ends the lease on `repo` for `workset` now.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct RevokeMainPushes {
    pub workset: rho_agent_types::WorksetId,
    pub repo: Repo,
}

/// What the host knows of main pushes: every repository a workset's git
/// reached through Octo since the host started, or holds a lease on.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct MainPushes {
    pub repos: Vec<WorksetRepo>,
}

/// One repository one workset's agents reach.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct WorksetRepo {
    pub workset: rho_agent_types::WorksetId,
    pub repo: Repo,
    /// Until when its lease lets it push `main`, while one does.
    pub lease_until: Option<rho_agent_types::UnixMs>,
    /// When the host last refused it a protected-ref mutation for want of
    /// a lease, if it has since the host started and no lease came after.
    pub refused_at: Option<rho_agent_types::UnixMs>,
}

/// A bounded, client-produced performance snapshot, kept under the
/// agent host's state directory.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GuiTelemetryUpload {
    pub snapshot: Vec<u8>,
}

/// Installs platform secrets into the agent host's RAM-only store.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct PlatformSecretsSet {
    pub secrets: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct PlatformStatus {
    pub running: bool,
    pub detail: String,
}

/// Approves a pending iroh client enrollment by its displayed code,
/// trusting that client's endpoint key persistently.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct IrohApprove {
    pub code: String,
}

/// Trusts an iroh endpoint in agent host memory. A privileged local-control
/// operation intended to be invoked through SSH.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct IrohTrustInMemory {
    pub endpoint_id: String,
}

/// Mints a pairing link: the client that opens it is trusted persistently,
/// as `IrohApprove` would trust it.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct IrohPair;

/// Revokes what an iroh endpoint was approved as: a client's trust, with
/// every connection it has open, or a GCCP host's approval with every
/// acceptance of an address on it.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct IrohRevoke {
    pub endpoint_id: String,
}

/// Lists the devices the host trusts for good, each by its key: those an
/// `IrohApprove` or a pairing link trusted. `IrohRevoke` takes one back.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct IrohDevices;

/// What the calling device is called, for [`IrohDevices`] to list it by:
/// its machine's name and system, such as `maan-x1 · linux`.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct NameDevice {
    pub name: String,
}

/// A device the host trusts, as [`IrohDevices`] lists it.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct IrohDevice {
    /// Its endpoint id: 52 of z-base-32.
    pub endpoint_id: String,
    /// What it calls itself ([`NameDevice`]); `None` until it has said.
    pub name: Option<String>,
    /// When the host came to trust it, in seconds since the Unix epoch on
    /// the host's clock.
    pub trusted_at_unix_secs: u64,
    /// The call came over this key: it is the device that asks.
    pub asking: bool,
}

/// Lists whom the host talks to over GCCP: the harnesses the user
/// approved, and the addresses on them that agents accepted.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GccpList;

/// What [`GccpList`] is answered with.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GccpState {
    /// The host's own endpoint id, which another harness's owner approves;
    /// `None` when the host has no iroh endpoint and so speaks no GCCP.
    pub endpoint: Option<String>,
    pub hosts: Vec<GccpHost>,
    pub contacts: Vec<GccpContact>,
}

/// A harness the user approved.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GccpHost {
    /// Its endpoint id: 52 of z-base-32.
    pub endpoint: String,
    /// What the user named it.
    pub name: String,
}

/// One accepted GCCP address.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GccpContact {
    /// The agent that accepted it, by its id.
    pub agent: String,
    /// `<endpoint id>/<local id>`.
    pub address: String,
    /// What the agent named it.
    pub name: String,
}

/// Approves the harness at an endpoint as a GCCP host, under a name: the
/// host's agents may accept addresses on it, and it may open GCCP
/// connections. It is not a client of the host and gets nothing an
/// `IrohApprove`d one does. Approving it again renames it. `IrohRevoke`
/// takes the approval back.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GccpApprove {
    pub endpoint: String,
    pub name: String,
}

/// Takes back an agent's acceptance of a GCCP address: nothing more crosses
/// between the two.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct GccpRemove {
    pub agent: String,
    pub address: String,
}

/// Copies the agent host's database for inspection, as of its latest commit
/// and ready to open without repair.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct Snapshot;

/// Drops the savepoints the agent host's migrations recorded, once they are
/// verified: in its own write, so the agent host keeps running.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct ForgetSavepoints;

/// Reclaim unused pages while the host remains online. Database access
/// pauses while pages move; recovery savepoints must be removed explicitly.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub struct CompactDatabase;

/// A read-only `rho debug` report, rendered from the agent host's live
/// database: copying a large database costs more than reading it.
#[derive(Clone, Debug, PartialEq, Encode, Decode, Pack, Unpack)]
pub enum DebugReport {
    Agents,
    Context,
    Transcript { agent: String, max_chars: u64 },
}

/// Maximum encoded GUI performance snapshot accepted by the agent host.
pub const MAX_GUI_TELEMETRY_BYTES: usize = 8 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use rho_rpc::protocol::{self, Protocol};

    use super::*;

    fn round_trips<T>(message: T)
    where
        T: senax_encoder::Packer + senax_encoder::Unpacker + PartialEq + std::fmt::Debug,
    {
        let bytes = senax_encoder::pack(&message).unwrap();
        let mut slice: &[u8] = &bytes;
        let decoded: T = senax_encoder::unpack(&mut slice).unwrap();
        assert_eq!(message, decoded);
    }

    fn repo(text: &str) -> Repo {
        Repo::parse(text).unwrap()
    }

    #[test]
    fn requests_round_trip() {
        let workset: rho_agent_types::WorksetId = "0a1b2c3d4e5f".parse().unwrap();
        for request in [
            GitTransportPolicy {
                host: "github.com".to_owned(),
            }
            .into(),
            AllowMainPushes {
                workset,
                repo: repo("acme/rho"),
                lasts_ms: 30 * 60 * 1000,
                asked: Some(AskedIn {
                    thread: rho_agent_types::MessageId(rho_agent_types::ChatSeq(7)),
                    settles: Some(rho_agent_types::MessageVersion {
                        message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(9)),
                        version: rho_agent_types::ChatSeq(11),
                    }),
                }),
            }
            .into(),
            RevokeMainPushes {
                workset,
                repo: repo("acme/rho"),
            }
            .into(),
            GuiTelemetryUpload {
                snapshot: br#"{"version":1}"#.to_vec(),
            }
            .into(),
            Snapshot.into(),
            ForgetSavepoints.into(),
            CompactDatabase.into(),
            DebugReport::Transcript {
                agent: "00img8eiae3n".to_owned(),
                max_chars: 200,
            }
            .into(),
        ] {
            round_trips(Open::Request(request));
        }
        round_trips(MainPushes {
            repos: vec![WorksetRepo {
                workset,
                repo: repo("acme/rho"),
                lease_until: None,
                refused_at: Some(rho_agent_types::UnixMs(9)),
            }],
        });
    }

    /// One repository has one name, however a remote spells it, and what
    /// names no repository is refused, on the wire too.
    #[test]
    fn a_repo_is_owner_and_name_in_lowercase() {
        assert_eq!(repo("Acme/Rho.git"), repo("acme/rho"));
        assert_eq!(repo("acme/rho").name(), "rho");
        for bad in [
            "acme",
            "acme/",
            "/rho",
            "acme/rho/extra",
            "acme/..",
            "ac me/rho",
        ] {
            assert!(Repo::parse(bad).is_err(), "{bad}");
        }
        let forged = senax_encoder::pack(&"acme/../rho".to_owned()).unwrap();
        assert!(senax_encoder::unpack::<Repo>(&mut forged.as_ref()).is_err());
    }

    /// A clone address on GitHub names its repository however it is
    /// spelled; one elsewhere, a path on the host, or one that names no
    /// `owner/name` names none.
    #[test]
    fn a_github_clone_address_names_its_repo() {
        for address in [
            "git@github.com:Acme/Rho.git",
            "ssh://git@github.com:22/acme/rho.git/",
            "https://github.com/acme/rho",
            "https://user@github.com/acme/rho.git",
        ] {
            assert_eq!(
                Repo::on_github(address),
                Some(repo("acme/rho")),
                "{address}"
            );
        }
        for address in [
            "git@gitlab.com:acme/rho.git",
            "https://github.com.evil.test/acme/rho",
            "https://github.com/acme",
            "https://github.com/acme/rho/tree/main",
            "/src/acme/rho",
            "~/acme/rho",
            "github.com/acme/rho",
        ] {
            assert_eq!(Repo::on_github(address), None, "{address}");
        }
    }

    /// A protocol's opening survives the envelope, and reads as no other
    /// protocol.
    #[test]
    fn stream_openings_round_trip() {
        let envelope = protocol::Open::of(&Open::MainPushes).unwrap();
        assert_eq!(envelope.unpack::<Open>().unwrap(), Open::MainPushes);
        let other = protocol::Open {
            protocol: Protocol::Voice,
            open: envelope.open.clone(),
        };
        assert!(other.unpack::<Open>().is_err());
    }
}

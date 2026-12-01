//! The attached agent hosts. Each host is one [`Connection`] plus the liveness
//! the chrome reports; all of them feed a single tagged event stream, so the
//! workspace handles one ordered sequence instead of polling per host.
//!
//! Hosts are addressed by [`HostId`], assigned here in attachment order.
//! Agent ids are already unique across machines, so the id is
//! for routing — which socket a command goes down — not for disambiguation.

use std::sync::Arc;

use crate::connection::Connection;
use crate::{AttachTarget, HostId, HostSink, HostStream};

/// Where a host is in its connection lifecycle. Only `Online` accepts
/// commands; the rest exist so the chrome can say which host is unwell
/// without implying the others are.
#[derive(Clone, Debug, PartialEq)]
pub enum HostStatus {
    /// Dialing, or connected but still waiting for the first `Ready`.
    Connecting,
    Online,
    /// Connected, but the connection has gone quiet; it may still
    /// recover. For how long is never said.
    Recovering,
    /// Dropped, or not reached, for this reason; the window dials again by
    /// itself, and a host dialled again and again stays as it was.
    Disconnected(String),
    /// The host will not take this device until the user does something,
    /// for this reason, said after the host's name: `speaks rho/ui/72 ·
    /// this window speaks rho/ui/73`. A host on another wire is dialled
    /// again every few minutes, to find one side updated; for any other
    /// reason nothing dials it again until the user does.
    Refused(String),
    /// The host does not trust this device yet; `command`, run on the
    /// host, enrolls it.
    Unenrolled(String),
}

impl HostStatus {
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Online | Self::Recovering)
    }

    /// What the host needs of the user, said after its name (`lab does
    /// not trust this device yet`), when it needs anything.
    pub fn needs(&self) -> Option<String> {
        match self {
            Self::Refused(reason) => Some(reason.clone()),
            Self::Unenrolled(_) => Some("does not trust this device yet".to_owned()),
            Self::Online | Self::Connecting | Self::Recovering | Self::Disconnected(_) => None,
        }
    }
}

/// How the window shows a host (`hosts.Host`). An away host is an
/// everyday state the window says calmly; only a host that needs the
/// user's hand, or an away one the screen in view needs, is an alarm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Online,
    /// Dialling, before the host first answers.
    Connecting,
    /// Dropped or gone quiet; the window dials again by itself.
    Away,
    /// It will not answer until the user does something: enrol this
    /// device, mend an SSH login, or update one side to the other's wire.
    NeedsYou,
}

impl Reach {
    pub fn of(status: &HostStatus) -> Self {
        match status {
            HostStatus::Online => Self::Online,
            HostStatus::Connecting => Self::Connecting,
            HostStatus::Recovering | HostStatus::Disconnected(_) => Self::Away,
            HostStatus::Refused(_) | HostStatus::Unenrolled(_) => Self::NeedsYou,
        }
    }
}

/// A host's state in the user's words, with why when it is away or needs
/// them: `online`, `away · connection lost`, `needs you · enroll this
/// device on the host: rho enroll …`. Never how long, so nothing ticks.
pub fn status_words(status: &HostStatus) -> String {
    match status {
        HostStatus::Online => "online".to_owned(),
        HostStatus::Connecting => "connecting".to_owned(),
        HostStatus::Recovering => "away · not answering".to_owned(),
        HostStatus::Disconnected(reason) => format!("away · {reason}"),
        HostStatus::Refused(reason) => format!("needs you · {reason}"),
        HostStatus::Unenrolled(command) => {
            format!("needs you · enroll this device on the host: {command}")
        }
    }
}

/// The attached hosts the deal cannot count on now. Some hosts away is an
/// everyday state: an empty deal says so after `nothing waits`, and the
/// global status bar names them, never the Desk's own rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostsAway {
    away: Vec<String>,
    connecting: Vec<String>,
}

impl HostsAway {
    pub fn of(hosts: &Hosts) -> Self {
        Self::from_statuses(hosts.iter().map(|host| (host.name.as_str(), &host.status)))
    }

    /// A host that dropped or has gone quiet is away; one dialling for
    /// the first time is connecting. One that needs the user is neither:
    /// it is a card of its own, so the deal is not empty of it.
    pub fn from_statuses<'a>(hosts: impl IntoIterator<Item = (&'a str, &'a HostStatus)>) -> Self {
        let mut away = Self::default();
        for (name, status) in hosts {
            match Reach::of(status) {
                Reach::Online | Reach::NeedsYou => {}
                Reach::Connecting => away.connecting.push(name.to_owned()),
                Reach::Away => away.away.push(name.to_owned()),
            }
        }
        away
    }

    /// `lab away`, `2 hosts away · lab connecting`; nothing while every
    /// host answers.
    pub fn note(&self) -> Option<String> {
        let group = |names: &[String], state: &str| match names {
            [] => None,
            [name] => Some(format!("{name} {state}")),
            many => Some(format!("{} hosts {state}", many.len())),
        };
        let parts: Vec<String> = group(&self.away, "away")
            .into_iter()
            .chain(group(&self.connecting, "connecting"))
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// What the echo line says when a deal finds nothing: in the project
    /// the deal is focused on, when it is.
    pub fn nothing_waits(&self, in_project: Option<&str>) -> String {
        let nothing = match in_project {
            Some(project) => format!("nothing waits in {project}"),
            None => "nothing waits".to_owned(),
        };
        match self.note() {
            Some(note) => format!("{nothing} · {note}"),
            None => nothing,
        }
    }
}

/// One part of the status line's host notice, and whether it is an alarm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub words: String,
    pub alarm: bool,
}

/// The status line's notice of the hosts that do not answer
/// (`window.Status line`): hosts that need the user, as an alarm; the away
/// hosts the screen in view reads (`needed`), such as the one its thread
/// lives on or every host on the usage chart, as an alarm; the rest away
/// or connecting, calmly. Nothing while every host answers.
pub fn notice<'a>(
    hosts: impl IntoIterator<Item = (&'a str, Reach)>,
    needed: &[&str],
) -> Vec<Notice> {
    let mut needs_you = Vec::new();
    let mut away = Vec::new();
    let mut connecting = Vec::new();
    let mut alarm = Vec::new();
    for (name, reach) in hosts {
        match reach {
            Reach::Online => {}
            Reach::NeedsYou => needs_you.push(name),
            Reach::Away if needed.contains(&name) => alarm.push(name),
            Reach::Away => away.push(name),
            Reach::Connecting => connecting.push(name),
        }
    }
    let group = |names: &[&str], one: &str, many: &str| match names {
        [] => None,
        [name] => Some(format!("{name} {one}")),
        names => Some(format!("{} hosts {many}", names.len())),
    };
    let calm: Vec<String> = group(&away, "away", "away")
        .into_iter()
        .chain(group(&connecting, "connecting", "connecting"))
        .collect();
    group(&needs_you, "needs you", "need you")
        .into_iter()
        .chain(group(&alarm, "away", "away"))
        .map(|words| Notice { words, alarm: true })
        .chain((!calm.is_empty()).then(|| Notice {
            words: calm.join(" · "),
            alarm: false,
        }))
        .collect()
}

pub struct Host {
    pub id: HostId,
    /// The short user-facing name: what the config called it, and what
    /// qualifies its agents' labels once more than one host is attached.
    pub name: String,
    pub target: AttachTarget,
    pub status: HostStatus,
    /// When `status` last changed.
    pub since: std::time::SystemTime,
    connection: Connection,
}

impl Host {
    pub fn connection(&self) -> &Connection {
        &self.connection
    }
}

/// Every attached agent host, in attachment order, and the shared event stream
/// they write to.
pub struct Hosts {
    hosts: Vec<Host>,
    next_id: u32,
    events: Arc<dyn HostSink>,
}

impl Hosts {
    /// Nothing is attached yet. Every connection's control events go to
    /// `events`, whatever the reader behind it makes of them.
    pub fn new(events: Arc<dyn HostSink>) -> Self {
        Self {
            hosts: Vec::new(),
            next_id: 0,
            events,
        }
    }

    /// Dials an agent host and starts feeding its events into the shared
    /// stream. Attaching is fire-and-forget: the host appears immediately
    /// as `Connecting` and reports its own progress through the stream.
    /// `streams` is handed the new id and the host's [`crate::Link`], and
    /// returns the streams the host carries, opened again on every
    /// reconnect.
    pub fn attach(
        &mut self,
        name: String,
        target: AttachTarget,
        streams: impl FnOnce(HostId, crate::Link) -> Vec<Arc<dyn HostStream>>,
        runtime: &tokio::runtime::Handle,
    ) -> HostId {
        let id = HostId(self.next_id);
        let connection = crate::connection::spawn(
            id,
            target.clone(),
            self.events.clone(),
            |link| streams(id, link),
            runtime,
        );
        self.push(name, target, connection)
    }

    /// Attaches a host that lives in this process, for a test: nothing
    /// dials `target`, which only names the machine, and every stream
    /// opened to the host arrives on the receiver, far end first, for the
    /// test to answer as the host would. It stays `Connecting` until the
    /// test says otherwise.
    pub fn attach_in_process(
        &mut self,
        name: String,
        target: AttachTarget,
        streams: impl FnOnce(HostId, crate::Link) -> Vec<Arc<dyn HostStream>>,
    ) -> (HostId, crate::InProcessHost) {
        let id = HostId(self.next_id);
        let (connection, opened) = crate::connection::in_process(|link| streams(id, link));
        (self.push(name, target, connection), opened)
    }

    fn push(&mut self, name: String, target: AttachTarget, connection: Connection) -> HostId {
        let id = HostId(self.next_id);
        self.next_id += 1;
        self.hosts.push(Host {
            id,
            name,
            target,
            status: HostStatus::Connecting,
            since: std::time::SystemTime::now(),
            connection,
        });
        id
    }

    /// Drops a host and tears its connection down. Surfaces and transcripts
    /// belonging to it are the workspace's to clean up.
    pub fn detach(&mut self, host: HostId) -> Option<Host> {
        let index = self.hosts.iter().position(|entry| entry.id == host)?;
        Some(self.hosts.remove(index))
    }

    pub fn get(&self, host: HostId) -> Option<&Host> {
        self.hosts.iter().find(|entry| entry.id == host)
    }

    pub fn get_mut(&mut self, host: HostId) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|entry| entry.id == host)
    }

    pub fn by_key(&self, key: &crate::HostKey) -> Option<&Host> {
        self.hosts.iter().find(|entry| entry.target.key() == *key)
    }

    pub fn by_name(&self, name: &str) -> Option<&Host> {
        self.hosts.iter().find(|entry| entry.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Host> {
        self.hosts.iter()
    }

    pub fn len(&self) -> usize {
        self.hosts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }

    pub fn connection(&self, host: HostId) -> Option<&Connection> {
        self.get(host).map(Host::connection)
    }

    /// The way a client crate reaches `host`. A host detached since
    /// answers as a dropped one does: not connected.
    pub fn link(&self, host: HostId) -> crate::Link {
        self.connection(host)
            .map_or_else(crate::Link::detached, Connection::link)
    }

    /// Makes one call of `host`'s machine; see [`Self::link`].
    pub fn call<C: rho_rpc::protocol::Call>(
        &self,
        host: HostId,
        call: C,
    ) -> impl std::future::Future<Output = anyhow::Result<C::Reply>> + Send + 'static {
        self.link(host).call(call)
    }

    pub fn is_online(&self, host: HostId) -> bool {
        self.get(host).is_some_and(|entry| entry.status.is_online())
    }

    /// Any host answering at all: the weakest precondition, for actions that
    /// pick their own host later.
    pub fn any_online(&self) -> bool {
        self.hosts.iter().any(|host| host.status.is_online())
    }

    /// Every host id, in the order they were added.
    pub fn ids(&self) -> Vec<HostId> {
        self.hosts.iter().map(|host| host.id).collect()
    }

    /// Says `host` is at `status`, and whether that changed anything: a
    /// host dialled again and again says the same each time.
    pub fn set_status(&mut self, host: HostId, status: HostStatus) -> bool {
        match self.get_mut(host) {
            Some(entry) if entry.status != status => {
                entry.status = status;
                entry.since = std::time::SystemTime::now();
                true
            }
            _ => false,
        }
    }

    /// The status line for the bottom strip: the unhealthiest host, with its
    /// name when there is more than one to tell apart.
    pub fn worst_status(&self) -> Option<(String, HostStatus)> {
        let rank = |status: &HostStatus| match status {
            HostStatus::Disconnected(_) | HostStatus::Refused(_) | HostStatus::Unenrolled(_) => 3,
            HostStatus::Recovering => 2,
            HostStatus::Connecting => 1,
            HostStatus::Online => 0,
        };
        let host = self
            .hosts
            .iter()
            .filter(|host| rank(&host.status) > 0)
            .max_by_key(|host| rank(&host.status))?;
        Some((host.name.clone(), host.status.clone()))
    }

    /// What this host is called where a name has to say which machine.
    pub fn host_label(&self, host: HostId) -> String {
        self.get(host)
            .map(|entry| entry.name.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod reach_tests {
    use super::*;

    /// Dropped, gone quiet, refused or never enrolled: four states, in
    /// words that never count seconds.
    #[test]
    fn every_status_is_one_of_four_states_in_still_words() {
        for (status, reach, words) in [
            (HostStatus::Online, Reach::Online, "online"),
            (HostStatus::Connecting, Reach::Connecting, "connecting"),
            (HostStatus::Recovering, Reach::Away, "away · not answering"),
            (
                HostStatus::Disconnected("connection lost".into()),
                Reach::Away,
                "away · connection lost",
            ),
            (
                HostStatus::Refused("speaks rho/ui/72 · this window speaks rho/ui/73".into()),
                Reach::NeedsYou,
                "needs you · speaks rho/ui/72 · this window speaks rho/ui/73",
            ),
            (
                HostStatus::Unenrolled("rho enroll 7f3".into()),
                Reach::NeedsYou,
                "needs you · enroll this device on the host: rho enroll 7f3",
            ),
        ] {
            assert_eq!(Reach::of(&status), reach, "{status:?}");
            assert_eq!(status_words(&status), words);
        }
    }

    fn away(hosts: &[(&str, HostStatus)]) -> HostsAway {
        HostsAway::from_statuses(hosts.iter().map(|(name, status)| (*name, status)))
    }

    #[test]
    fn hosts_that_answer_leave_nothing_to_note() {
        for hosts in [
            vec![],
            vec![("lab", HostStatus::Online), ("reef", HostStatus::Online)],
        ] {
            let away = away(&hosts);
            assert_eq!(away.note(), None);
            assert_eq!(away.nothing_waits(None), "nothing waits");
        }
    }

    #[test]
    fn a_host_still_connecting_is_noted() {
        let one = away(&[("lab", HostStatus::Connecting)]);
        assert_eq!(one.note().as_deref(), Some("lab connecting"));
        assert_eq!(one.nothing_waits(None), "nothing waits · lab connecting");
        let both = away(&[
            ("lab", HostStatus::Connecting),
            ("reef", HostStatus::Connecting),
        ]);
        assert_eq!(
            both.nothing_waits(None),
            "nothing waits · 2 hosts connecting"
        );
    }

    /// An away host is an everyday state, whatever kept it away: a drop or
    /// a connection gone quiet. It is named calmly and never with how long.
    #[test]
    fn hosts_away_are_noted_calmly() {
        let lab_away = away(&[
            ("lab", HostStatus::Disconnected("refused".into())),
            ("reef", HostStatus::Online),
        ]);
        assert_eq!(lab_away.nothing_waits(None), "nothing waits · lab away");
        let all_away = away(&[
            ("lab", HostStatus::Recovering),
            ("reef", HostStatus::Disconnected("connection lost".into())),
        ]);
        assert_eq!(all_away.note().as_deref(), Some("2 hosts away"));
        let mixed = away(&[
            ("lab", HostStatus::Disconnected("refused".into())),
            ("reef", HostStatus::Connecting),
            ("sea", HostStatus::Online),
        ]);
        assert_eq!(
            mixed.nothing_waits(None),
            "nothing waits · lab away · reef connecting"
        );
        assert!(
            !all_away.note().unwrap().contains("12s"),
            "no ticking counter"
        );
    }

    /// A host that needs the user is a card, not a host away: the deal
    /// that finds nothing else does not name it as away.
    #[test]
    fn a_host_that_needs_you_is_not_noted_away() {
        let hosts = away(&[
            ("lab", HostStatus::Refused("refused the ssh login".into())),
            ("reef", HostStatus::Unenrolled("rho enroll 7f3".into())),
            ("sea", HostStatus::Recovering),
        ]);
        assert_eq!(hosts.nothing_waits(None), "nothing waits · sea away");
    }

    /// An empty focused deal names the project it looked in.
    #[test]
    fn an_empty_focused_deal_names_its_project() {
        let lab_away = away(&[("lab", HostStatus::Disconnected("refused".into()))]);
        assert_eq!(
            lab_away.nothing_waits(Some("tide")),
            "nothing waits in tide · lab away"
        );
        assert_eq!(
            away(&[]).nothing_waits(Some("tide")),
            "nothing waits in tide"
        );
    }

    fn notice_of(hosts: &[(&str, Reach)], needed: &[&str]) -> Vec<(String, bool)> {
        notice(hosts.iter().copied(), needed)
            .into_iter()
            .map(|notice| (notice.words, notice.alarm))
            .collect()
    }

    fn calm(words: &str) -> (String, bool) {
        (words.to_owned(), false)
    }

    fn alarm(words: &str) -> (String, bool) {
        (words.to_owned(), true)
    }

    /// An away host is everyday: a calm note on every screen, never red.
    #[test]
    fn an_away_host_is_a_calm_note() {
        assert!(notice_of(&[("lab", Reach::Online)], &[]).is_empty());
        assert_eq!(
            notice_of(&[("lab", Reach::Away), ("reef", Reach::Online)], &[]),
            [calm("lab away")]
        );
        assert_eq!(
            notice_of(
                &[
                    ("lab", Reach::Away),
                    ("reef", Reach::Away),
                    ("sea", Reach::Connecting)
                ],
                &["kelp"]
            ),
            [calm("2 hosts away · sea connecting")],
            "a screen on another host needs none of them"
        );
    }

    /// Red only for a host the screen in view needs, and for one that
    /// needs the user's hand, wherever they are.
    #[test]
    fn red_is_for_the_host_in_view_and_for_one_that_needs_you() {
        assert_eq!(
            notice_of(&[("lab", Reach::Away), ("reef", Reach::Away)], &["lab"]),
            [alarm("lab away"), calm("reef away")]
        );
        assert_eq!(
            notice_of(
                &[
                    ("lab", Reach::Away),
                    ("reef", Reach::Away),
                    ("sea", Reach::Away)
                ],
                &["lab", "reef"]
            ),
            [alarm("2 hosts away"), calm("sea away")],
            "a screen that reads several hosts, as the usage chart does"
        );
        assert_eq!(
            notice_of(&[("lab", Reach::Connecting)], &["lab"]),
            [calm("lab connecting")],
            "dialling is not away"
        );
        assert_eq!(
            notice_of(&[("lab", Reach::NeedsYou), ("reef", Reach::Away)], &[]),
            [alarm("lab needs you"), calm("reef away")]
        );
        assert_eq!(
            notice_of(&[("lab", Reach::NeedsYou), ("reef", Reach::NeedsYou)], &[]),
            [alarm("2 hosts need you")]
        );
    }
}

//! What the user says about the devices their hosts trust (`hosts.Device`):
//! each device's key, which a host trusts once a pairing link or an
//! enrollment code made it, and which a lost device's owner takes back.
//! A device is listed by the name it gives itself ([`this_device`]), with
//! every attached host that trusts it, so one `revoke device` takes it
//! back from all of them. From `Commands` on any screen.

use dioxus_native::prelude::*;
use rho_agent_hosts::protocol::{IrohDevice, IrohDevices, IrohRevoke};

use crate::command::{Command, Spelling};
use crate::prompt::matching;
use crate::{Answer, Frame, Prompt};

const LIST: &str = "list devices";
const REVOKE: &str = "revoke device";

pub(crate) static LIST_DEVICES: Spelling = Spelling {
    name: LIST,
    aliases: &[("devices", 9), ("trusted devices", 7), ("my devices", 6)],
    argument: None,
};

pub(crate) static REVOKE_DEVICE: Spelling = Spelling {
    name: REVOKE,
    aliases: &[
        ("lost device", 8),
        ("lost laptop", 7),
        ("lost phone", 7),
        ("untrust device", 6),
    ],
    argument: None,
};

/// The device commands, each asking every attached host.
pub(crate) fn commands() -> Vec<Command> {
    vec![
        Command::new(&LIST_DEVICES, |frame, _, _| gather(frame, LIST, list)),
        Command::new(&REVOKE_DEVICE, |frame, _, _| gather(frame, REVOKE, revoke)),
    ]
}

/// What this device calls itself on the hosts' lists: its machine's name
/// and system, `maan-x1 · linux`, or the system alone where the machine
/// has no name of its own, as a phone has none.
pub(crate) fn this_device() -> String {
    let machine = ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .into_iter()
        .find_map(|file| std::fs::read_to_string(file).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty() && name != "localhost");
    let system = std::env::consts::OS;
    match machine {
        Some(machine) => format!("{machine} · {system}"),
        None => system.to_owned(),
    }
}

/// A device as every host that answered lists it.
#[derive(Clone, Debug, PartialEq)]
struct Device {
    key: String,
    name: Option<String>,
    /// It is the device asking.
    this: bool,
    /// When the first host came to trust it, in seconds since the epoch.
    since: u64,
    /// The hosts that trust it, by name, in attachment order.
    hosts: Vec<String>,
}

/// What every host said, and the hosts that did not answer.
struct Heard {
    devices: Vec<Device>,
    silent: Vec<String>,
}

/// The devices `answers` list, one each across the hosts that trust it.
fn merge(answers: Vec<(String, Vec<IrohDevice>)>) -> Vec<Device> {
    let mut devices: Vec<Device> = Vec::new();
    for (host, listed) in answers {
        for listed in listed {
            match devices
                .iter_mut()
                .find(|device| device.key == listed.endpoint_id)
            {
                Some(device) => {
                    device.hosts.push(host.clone());
                    device.since = device.since.min(listed.trusted_at_unix_secs);
                    device.this |= listed.asking;
                    device.name = device.name.take().or(listed.name);
                }
                None => devices.push(Device {
                    key: listed.endpoint_id,
                    name: listed.name,
                    this: listed.asking,
                    since: listed.trusted_at_unix_secs,
                    hosts: vec![host.clone()],
                }),
            }
        }
    }
    devices
}

/// Asks every attached host which devices it trusts, and hands what they
/// say to `then`; a host that does not answer is named, not waited on.
fn gather(frame: Frame, command: &'static str, then: fn(Frame, Heard)) {
    let hosts = frame.hosts();
    if hosts.is_empty() {
        return frame.echo(format!("{command}: no agent host is attached"));
    }
    let asked: Vec<_> = hosts
        .into_iter()
        .map(|host| {
            let answer = frame
                .link(host.id)
                .map(|link| frame.runtime().spawn(link.call(IrohDevices)));
            (host.name, answer)
        })
        .collect();
    frame.echo(format!("{command}: asking the hosts…"));
    spawn(async move {
        let mut answers = Vec::new();
        let mut silent = Vec::new();
        for (name, answer) in asked {
            match answer {
                Some(answer) => match answer.await {
                    Ok(Ok(listed)) => answers.push((name, listed)),
                    Ok(Err(_)) | Err(_) => silent.push(name),
                },
                None => silent.push(name),
            }
        }
        if answers.is_empty() {
            return frame.echo(format!("{command}: no host answered"));
        }
        if frame.is_asking() {
            return frame.echo(format!(
                "{command}: the hosts answered while another prompt was open · run it again"
            ));
        }
        then(
            frame,
            Heard {
                devices: merge(answers),
                silent,
            },
        );
    });
}

/// Every device the hosts trust, one row each; enter copies its key.
fn list(frame: Frame, heard: Heard) {
    if heard.devices.is_empty() {
        return frame.echo(format!("{LIST}: no host trusts a device's key"));
    }
    let rows: Vec<Answer> = heard.devices.iter().map(row).collect();
    let keys = rows.clone();
    frame.ask(Prompt::new(
        format!(
            "devices your hosts trust{} · enter copies its key:",
            away(&heard.silent)
        ),
        move |line| matching(&rows, line),
        move |frame, line, answer| {
            let key = answer.map_or(line, |answer| answer.key);
            let key = key.trim();
            if !keys.iter().any(|row| row.key == key) {
                return frame.echo(format!("{LIST}: no host trusts a device {key:?}"));
            }
            let copied = frame
                .shell()
                .is_some_and(|shell| shell.set_clipboard_text(key.to_owned()).is_ok());
            frame.echo(match copied {
                true => format!("copied: {key}"),
                false => format!("{LIST}: the clipboard took nothing · {key}"),
            });
        },
    ));
}

/// Takes back every answering host's trust in a device other than this
/// one: it must enroll again to reach any of them.
fn revoke(frame: Frame, heard: Heard) {
    let (this, others): (Vec<Device>, Vec<Device>) =
        heard.devices.into_iter().partition(|device| device.this);
    if others.is_empty() {
        return frame.echo(format!("{REVOKE}: your hosts trust no other device"));
    }
    let rows: Vec<Answer> = others.iter().map(row).collect();
    let silent = heard.silent;
    frame.ask(Prompt::new(
        format!(
            "revoke a device · every host that trusts it lets it go{}:",
            away(&silent)
        ),
        move |line| matching(&rows, line),
        move |frame, line, answer| {
            let key = answer.map_or(line, |answer| answer.key);
            let key = key.trim().to_owned();
            if this.iter().any(|device| device.key == key) {
                return frame.echo(format!(
                    "{REVOKE}: that is this device · revoke it from another"
                ));
            }
            let Some(device) = others.iter().find(|device| device.key == key).cloned() else {
                return frame.echo(format!("{REVOKE}: no host trusts a device {key:?}"));
            };
            revoke_everywhere(frame, device, silent.clone());
        },
    ));
}

/// Revokes `device` on each host that trusts it, and says where it went,
/// where it did not, and what it keeps.
fn revoke_everywhere(frame: Frame, device: Device, silent: Vec<String>) {
    let attached = frame.hosts();
    let asked: Vec<_> = device
        .hosts
        .iter()
        .map(|name| {
            let answer = attached
                .iter()
                .find(|host| host.name == *name)
                .and_then(|host| frame.link(host.id))
                .map(|link| {
                    frame.runtime().spawn(link.call(IrohRevoke {
                        endpoint_id: device.key.clone(),
                    }))
                });
            (name.clone(), answer)
        })
        .collect();
    spawn(async move {
        let mut revoked = Vec::new();
        let mut kept = silent;
        for (name, answer) in asked {
            let let_go = match answer {
                Some(answer) => matches!(answer.await, Ok(Ok(_))),
                None => false,
            };
            match let_go {
                true => revoked.push(name),
                false => kept.push(name),
            }
        }
        frame.echo(revoked_words(&device, &revoked, &kept));
    });
}

/// What the echo says once `device` is revoked on `revoked`: where it
/// still may be trusted, and that a revoke takes back no phrase.
fn revoked_words(device: &Device, revoked: &[String], kept: &[String]) -> String {
    let called = device.name.clone().unwrap_or_else(|| short(&device.key));
    let mut words = match revoked {
        [] => format!("{REVOKE}: no host let {called} go"),
        hosts => format!(
            "revoked: {called} · {} no longer trust it",
            hosts.join(", ")
        ),
    };
    if !kept.is_empty() {
        words.push_str(&format!(
            " · revoke it again once {} answers",
            kept.join(", ")
        ));
    }
    if !revoked.is_empty() {
        words.push_str(" · it keeps what it synced and your secret phrase");
    }
    words
}

/// ` · reef away`, for hosts that did not answer.
fn away(silent: &[String]) -> String {
    match silent {
        [] => String::new(),
        hosts => format!(" · {} away", hosts.join(", ")),
    }
}

/// A key's first characters, enough to tell one from another.
fn short(key: &str) -> String {
    key.chars().take(8).collect()
}

/// A device as a row: what it calls itself, then which hosts trust it,
/// since when, and the start of its key.
fn row(device: &Device) -> Answer {
    let since = i64::try_from(device.since)
        .ok()
        .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
        .map_or_else(
            || "trusted".to_owned(),
            |at| format!("since {}", at.strftime("%Y-%m-%d")),
        );
    let mut word = vec![device.hosts.join(", "), since, short(&device.key)];
    if device.this {
        word.insert(0, "this device".to_owned());
    }
    Answer {
        text: device
            .name
            .clone()
            .unwrap_or_else(|| "unnamed device".to_owned()),
        word: word.join(" · "),
        keys: String::new(),
        key: device.key.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(key: &str, name: Option<&str>, since: u64, asking: bool) -> IrohDevice {
        IrohDevice {
            endpoint_id: key.to_owned(),
            name: name.map(str::to_owned),
            trusted_at_unix_secs: since,
            asking,
        }
    }

    /// 2023-11-14 22:13:20 UTC, and a day later.
    const NOV_14: u64 = 1_700_000_000;
    const NOV_15: u64 = NOV_14 + 86_400;

    /// A device two hosts trust is one row, naming both hosts and the
    /// earlier trust; its name comes from whichever host has it.
    #[test]
    fn a_device_several_hosts_trust_is_one_row_naming_them() {
        let devices = merge(vec![
            (
                "lab".into(),
                vec![
                    listed("kq7xaaaabbbb", None, NOV_15, false),
                    listed("zz9mccccdddd", Some("maan-x1 · linux"), NOV_14, true),
                ],
            ),
            (
                "reef".into(),
                vec![listed(
                    "kq7xaaaabbbb",
                    Some("pixel · android"),
                    NOV_14,
                    false,
                )],
            ),
        ]);
        assert_eq!(devices.len(), 2);
        let phone = row(&devices[0]);
        assert_eq!(phone.text, "pixel · android");
        assert_eq!(phone.word, "lab, reef · since 2023-11-14 · kq7xaaaa");
        assert_eq!(phone.key, "kq7xaaaabbbb");
        let this = row(&devices[1]);
        assert_eq!(this.word, "this device · lab · since 2023-11-14 · zz9mcccc");
        assert_eq!(
            row(&merge(vec![(
                "lab".into(),
                vec![listed("ab", None, NOV_14, false)]
            )])[0])
            .text,
            "unnamed device"
        );
    }

    /// The typed words find a row by its name, a host or its key's start.
    #[test]
    fn the_typed_words_find_a_row_by_name_host_or_key() {
        let rows: Vec<Answer> = merge(vec![(
            "lab".into(),
            vec![
                listed("kq7xaaaa", Some("pixel · android"), NOV_14, false),
                listed("zz9mcccc", Some("maan-x1 · linux"), NOV_14, true),
            ],
        )])
        .iter()
        .map(row)
        .collect();
        let keys = |line: &str| -> Vec<String> {
            matching(&rows, line)
                .into_iter()
                .map(|row| row.key)
                .collect()
        };
        assert_eq!(keys("pixel"), ["kq7xaaaa"]);
        assert_eq!(keys("Q7X"), ["kq7xaaaa"]);
        assert_eq!(keys("this"), ["zz9mcccc"]);
        assert_eq!(keys("lab"), ["kq7xaaaa", "zz9mcccc"]);
    }

    /// The echo says which hosts let the device go, which may still trust
    /// it, and that it keeps the phrase.
    #[test]
    fn a_revoke_says_where_it_went_and_what_the_device_keeps() {
        let phone = Device {
            key: "kq7xaaaabbbb".into(),
            name: Some("pixel · android".into()),
            this: false,
            since: NOV_14,
            hosts: vec!["lab".into(), "reef".into()],
        };
        assert_eq!(
            revoked_words(&phone, &["lab".into(), "reef".into()], &[]),
            "revoked: pixel · android · lab, reef no longer trust it · it keeps what it synced and your secret phrase"
        );
        assert_eq!(
            revoked_words(&phone, &["lab".into()], &["kelp".into()]),
            "revoked: pixel · android · lab no longer trust it · revoke it again once kelp answers · it keeps what it synced and your secret phrase"
        );
        let unnamed = Device {
            name: None,
            ..phone
        };
        assert_eq!(
            revoked_words(&unnamed, &[], &["lab".into()]),
            "revoke device: no host let kq7xaaaa go · revoke it again once lab answers"
        );
    }

    #[test]
    fn this_device_names_its_system() {
        assert!(this_device().ends_with(std::env::consts::OS));
    }
}

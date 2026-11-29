//! What the user says about the devices a host trusts (`hosts.Device`):
//! each device's key, which the host trusts once a pairing link or an
//! enrollment code made it, and which a lost device's owner takes back.
//! From `Commands` on any screen, asking for a host when more than one is
//! attached.

use rho_agent_hosts::protocol::{IrohDevice, IrohDevices, IrohRevoke};

use crate::command::{Command, Spelling};
use crate::hosts::{choose_host, when_host_answers};
use crate::prompt::matching;
use crate::{Answer, Frame, HostView, Prompt};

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

/// The device commands, each asking for a host when more than one is
/// attached.
pub(crate) fn commands() -> Vec<Command> {
    vec![
        Command::new(&LIST_DEVICES, |frame, _, _| choose_host(frame, LIST, list)),
        Command::new(&REVOKE_DEVICE, |frame, _, _| {
            choose_host(frame, REVOKE, revoke)
        }),
    ]
}

/// Every device the host trusts, one row each by its key; enter copies
/// the key.
fn list(frame: Frame, host: HostView) {
    let name = host.name.clone();
    when_host_answers(frame, LIST, host, IrohDevices, move |frame, devices| {
        if devices.is_empty() {
            return frame.echo(format!("{LIST}: {name} trusts no device's key"));
        }
        let rows: Vec<Answer> = devices.iter().map(row).collect();
        let keys = rows.clone();
        frame.ask(Prompt::new(
            format!("devices {name} trusts · enter copies:"),
            move |line| matching(&rows, line),
            move |frame, line, answer| {
                let key = answer.map_or(line, |answer| answer.key);
                let key = key.trim();
                if !keys.iter().any(|row| row.key == key) {
                    return frame.echo(format!("{LIST}: {name} trusts no device {key:?}"));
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
    });
}

/// Takes back the host's trust in a device other than this one, chosen
/// from those it trusts: the device must enroll again to reach the host.
fn revoke(frame: Frame, host: HostView) {
    let name = host.name.clone();
    let id = host.id;
    when_host_answers(frame, REVOKE, host, IrohDevices, move |frame, devices| {
        let (asking, others): (Vec<IrohDevice>, Vec<IrohDevice>) =
            devices.into_iter().partition(|device| device.asking);
        if others.is_empty() {
            return frame.echo(format!("{REVOKE}: {name} trusts no other device"));
        }
        let rows: Vec<Answer> = others.iter().map(row).collect();
        frame.ask(Prompt::new(
            format!("revoke a device {name} trusts:"),
            move |line| matching(&rows, line),
            move |frame, line, answer| {
                let key = answer.map_or(line, |answer| answer.key);
                let key = key.trim().to_owned();
                if asking.iter().any(|device| device.endpoint_id == key) {
                    return frame.echo(format!(
                        "{REVOKE}: that is this device · revoke it from another"
                    ));
                }
                if !others.iter().any(|device| device.endpoint_id == key) {
                    return frame.echo(format!("{REVOKE}: {name} trusts no device {key:?}"));
                }
                let Some(host) = frame.hosts().into_iter().find(|host| host.id == id) else {
                    return frame.echo(format!("{REVOKE}: {name} is no longer attached"));
                };
                let said = format!("revoked: {name} no longer trusts {key}");
                let call = IrohRevoke { endpoint_id: key };
                when_host_answers(frame, REVOKE, host, call, move |frame, _| frame.echo(said));
            },
        ));
    });
}

/// A device as a row: its key, and when the host came to trust it.
fn row(device: &IrohDevice) -> Answer {
    let since = i64::try_from(device.trusted_at_unix_secs)
        .ok()
        .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
        .map_or_else(
            || "trusted".to_owned(),
            |at| format!("trusted since {}", at.strftime("%Y-%m-%d")),
        );
    Answer {
        text: device.endpoint_id.clone(),
        word: match device.asking {
            true => format!("this device · {since}"),
            false => since,
        },
        keys: String::new(),
        key: device.endpoint_id.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(key: &str, asking: bool) -> IrohDevice {
        IrohDevice {
            endpoint_id: key.to_owned(),
            // 2023-11-14 22:13:20 UTC.
            trusted_at_unix_secs: 1_700_000_000,
            asking,
        }
    }

    #[test]
    fn a_row_is_the_key_and_since_when_this_device_marked() {
        let this = row(&device("aaa", true));
        assert_eq!((this.text.as_str(), this.key.as_str()), ("aaa", "aaa"));
        assert_eq!(this.word, "this device · trusted since 2023-11-14");
        assert_eq!(row(&device("bbb", false)).word, "trusted since 2023-11-14");
    }

    #[test]
    fn the_typed_words_find_a_row_by_its_key_or_by_this_device() {
        let rows: Vec<Answer> = [device("kq7x", true), device("zz9m", false)]
            .iter()
            .map(row)
            .collect();
        let keys = |line: &str| -> Vec<String> {
            matching(&rows, line)
                .into_iter()
                .map(|row| row.key)
                .collect()
        };
        assert_eq!(keys("Q7"), ["kq7x"]);
        assert_eq!(keys("this"), ["kq7x"]);
        assert_eq!(keys(""), ["kq7x", "zz9m"]);
    }
}

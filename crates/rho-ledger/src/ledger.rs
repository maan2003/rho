//! Device-owned logs. The host sees only log ids, offsets, and opaque bytes.
use std::collections::BTreeMap;

use redb::TableDefinition;
use rho_db::{RhoDb, Sen, SenValue};
use senax_encoder::{Decode, Encode};

use crate::protocol::{DeviceId, LogId};
use crate::secret::Secret;
use crate::{seal, store};

const SELF: TableDefinition<(), Sen<SelfRecord>> = TableDefinition::new("ledger_self_v1");
const READ: TableDefinition<[u8; 16], u64> = TableDefinition::new("ledger_read_v2");
const UNSENT: TableDefinition<u64, Sen<Envelope>> = TableDefinition::new("ledger_unsent_v2");
// What older builds kept, and the note slots that notes synced through
// before they were facts in the log. Every device has converted it; drop
// it once.
const RETIRED: [&str; 8] = [
    "ledger_merged_v1",
    "ledger_own_v1",
    "ledger_seen_v1",
    "ledger_pending_v1",
    "ledger_segments_v1",
    "ledger_notes_v1",
    "ledger_note_hosts_v1",
    "ledger_note_seen_v1",
];
const KEY_CONTEXT: &str = "rho 2026-09-24 ledger";

#[derive(Clone, Debug, Encode, Decode)]
struct SelfRecord {
    device: DeviceId,
    #[senax(default)]
    phrase: Phrase,
    /// Where builds before `phrase` kept the phrase: [`Ledger::open`]
    /// carries it into `phrase`. Drop it once every device has opened
    /// with this build.
    #[senax(skip_default)]
    secret: Option<[u8; 16]>,
    clock: (u64, u32),
    seq: u64,
    since_base: u32,
    /// This device's own logs from before it paired again with another
    /// phrase ([`Ledger::pair_again`]): what they hold is in its logs now,
    /// and their copies on the hosts are never fetched again.
    #[senax(default)]
    retired: Vec<LogId>,
}
/// What this device holds of the user's phrase, and whether it asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
enum Phrase {
    /// The user has not answered whether they are new or hold a phrase.
    #[default]
    Unasked,
    /// The user chose to keep this device to itself.
    Declined,
    Held([u8; 16]),
    /// The user typed this before any host's ledger answered: nothing is
    /// sealed with it until one does and its logs open with it.
    Unverified([u8; 16]),
    /// The user said they are new before any host's ledger answered: their
    /// phrase is made once one does and holds nothing.
    New,
    /// Held as [`Phrase::Held`] is, made when the first host's ledger
    /// answered after the user said they are new: its words have not been
    /// shown to them to write down yet.
    Made([u8; 16]),
}

impl Phrase {
    /// The phrase this device holds and seals with, shown or not.
    fn held(self) -> Option<[u8; 16]> {
        match self {
            Phrase::Held(secret) | Phrase::Made(secret) => Some(secret),
            Phrase::Unasked | Phrase::Declined | Phrase::Unverified(_) | Phrase::New => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum Channel {
    Facts,
    Notes,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub log: LogId,
    pub device: DeviceId,
    pub channel: Channel,
    pub bytes: Vec<u8>,
}
#[derive(Clone, Debug, Encode, Decode)]
struct Envelope {
    device: DeviceId,
    channel: Channel,
    payloads: Vec<Vec<u8>>,
}
/// Why a user who said they are new is asked for their phrase instead:
/// a host holds what their other devices wrote.
pub const NEW_REFUSED: &str = "your other devices hold a phrase already: type it";

/// Whether this device holds the user's secret phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// It holds the phrase: what it says reaches the user's other devices.
    Paired,
    /// The user has not yet said whether they are new or hold a phrase.
    /// What it says stays on it meanwhile.
    Unasked,
    /// The user chose to keep it to itself: what it says stays on it until
    /// the user pairs it.
    Unpaired,
    /// It holds a phrase that no host has checked yet. What it says stays
    /// on it until the first host's ledger answers.
    Unverified,
    /// The user said they are new before any host's ledger answered. What
    /// it says stays on it until the first one answers: holding nothing,
    /// a phrase is made; holding what other devices wrote, it asks again.
    New,
}

/// What the first host's answer did with a phrase held unverified.
#[derive(Default)]
pub enum Verified {
    /// There was no phrase waiting for an answer.
    #[default]
    Nothing,
    /// The host lists logs whose first record has not arrived yet.
    Waiting,
    /// The phrase opens what the other devices wrote, or nothing was
    /// written: it is kept, and what this device said is sealed.
    Kept(Received),
    /// The phrase opens none of what the other devices wrote. The device
    /// is back to not having answered.
    Refused(Secret),
    /// The user is new, and the host holds nothing: this phrase is made
    /// for them, and what this device said is sealed with it.
    Made(Secret, Received),
    /// The user said they are new, but the host holds what their other
    /// devices wrote. The device is back to not having answered.
    Taken,
}
#[derive(Default)]
pub struct Received {
    pub items: Vec<Item>,
    pub unreadable: bool,
    pub needs_key: bool,
    pub device: Option<DeviceId>,
}

fn append_sealed(write: &mut rho_db::WriteTxn, secret: Secret, envelope: &Envelope) {
    let log = log_id(envelope.device, envelope.channel);
    let at = store::length_in(write, log);
    let plain = senax_encoder::encode(envelope).expect("encode ledger payloads");
    let record = seal::seal(&secret.derive(KEY_CONTEXT), log, at, &plain);
    assert!(
        store::append(write, log, at, &record),
        "own log appends at its end"
    );
    write
        .open_table(READ)
        .insert(log.0, at + record.len() as u64);
}

/// What this device said before it held the phrase, taken out of the
/// unsent table in the order it was said.
fn take_unsent(write: &mut rho_db::WriteTxn) -> Vec<Envelope> {
    let pending: Vec<_> = write
        .open_table(UNSENT)
        .iter()
        .map(|(key, envelope)| (key.value(), envelope.value().into_owned()))
        .collect();
    let mut unsent = write.open_table(UNSENT);
    for (index, _) in &pending {
        unsent.remove(*index);
    }
    pending.into_iter().map(|(_, envelope)| envelope).collect()
}

/// The first record of `log`, once all of it is held.
fn first_record(write: &mut rho_db::WriteTxn, log: LogId) -> Option<Vec<u8>> {
    whole_first_record(|from, max| store::read_in(write, log, from, max))
}

/// The first record of a log `read` reads, once all of it is held.
fn whole_first_record(mut read: impl FnMut(u64, usize) -> Vec<u8>) -> Option<Vec<u8>> {
    let head = read(0, 4);
    let len = u32::from_le_bytes(<[u8; 4]>::try_from(head.as_slice()).ok()?) as usize;
    let size = len.saturating_add(4);
    let record = read(0, size);
    (record.len() == size).then_some(record)
}

fn opens_first_record(write: &mut rho_db::WriteTxn, key: &[u8; 32], log: LogId) -> bool {
    first_record(write, log).is_some_and(|record| seal::open(key, log, 0, &record).is_some())
}

/// The most a record may hold, sealed: far more than any batch of facts
/// or a note's text, and under what a host frame carries. A length
/// beyond it is no record, and nothing after it could be.
const MAX_RECORD: usize = 64 * 1024 * 1024;

/// The envelope sealed in the record at `at` of `log`, with the record's
/// size, when it opens with `key` and is the log's own.
fn open_envelope(key: &[u8; 32], log: LogId, at: u64, bytes: &[u8]) -> Option<(usize, Envelope)> {
    let (size, plain) = seal::open(key, log, at, bytes)?;
    let envelope = senax_encoder::decode::<Envelope>(&mut plain.as_slice()).ok()?;
    (log_id(envelope.device, envelope.channel) == log).then_some((size, envelope))
}

/// Reads `log` on from where this device last read it, record by record,
/// as far as each opens with `key`. The first record that does not is cut
/// off with everything after it, so one bad record from a host is never
/// kept and the log can still grow from a host that holds it right. A
/// log's first record that is whole but sealed with another key is kept
/// alone: it is what a phrase is checked against. A record not yet whole
/// waits for the rest.
fn read_on(write: &mut rho_db::WriteTxn, key: &[u8; 32], log: LogId) -> Received {
    let mut received = Received::default();
    let from = write
        .open_table(READ)
        .get(log.0)
        .map_or(0, |offset| offset.value());
    let bytes = store::read_in(write, log, from, usize::MAX);
    let mut at = 0;
    while let Some(head) = bytes[at..].get(..4) {
        let len = u32::from_le_bytes(head.try_into().unwrap()) as usize;
        let framed = len <= MAX_RECORD;
        if framed && len + 4 > bytes.len() - at {
            break;
        }
        let offset = from + at as u64;
        let Some((size, envelope)) = framed
            .then(|| open_envelope(key, log, offset, &bytes[at..]))
            .flatten()
        else {
            received.unreadable = true;
            let keep = match offset {
                0 if framed => (len + 4) as u64,
                offset => offset,
            };
            store::truncate(write, log, keep);
            break;
        };
        received.device = Some(envelope.device);
        received
            .items
            .extend(envelope.payloads.into_iter().map(|bytes| Item {
                log,
                device: envelope.device,
                channel: envelope.channel,
                bytes,
            }));
        at += size;
    }
    write.open_table(READ).insert(log.0, from + at as u64);
    received
}

#[derive(Clone, Debug)]
pub struct Ledger {
    db: RhoDb,
}

pub fn log_id(device: DeviceId, channel: Channel) -> LogId {
    let mut hash = blake3::Hasher::new();
    hash.update(b"rho-ledger/log-id/1");
    hash.update(&device.0);
    hash.update(&[match channel {
        Channel::Facts => 0,
        Channel::Notes => 1,
    }]);
    LogId(hash.finalize().as_bytes()[..16].try_into().unwrap())
}

impl Ledger {
    pub async fn open(db: RhoDb) -> Self {
        let mut write = db.write().await;
        for table in RETIRED {
            write.delete_table(table);
        }
        store::open(&mut write);
        write.open_table(READ);
        write.open_table(UNSENT);
        let mut table = write.open_table(SELF);
        if table.get(()).is_none() {
            let mut id = [0; 16];
            rand::TryRng::try_fill_bytes(&mut rand::rngs::SysRng, &mut id).expect("system entropy");
            table.insert(
                (),
                SenValue::borrowed(&SelfRecord {
                    device: DeviceId(id),
                    phrase: Phrase::Unasked,
                    secret: None,
                    clock: (0, 0),
                    seq: 0,
                    since_base: 0,
                    retired: Vec::new(),
                }),
            );
        }
        // A phrase an older build kept moves to where it is kept now.
        let mut me = table.get(()).expect("ledger identity").value().into_owned();
        if let Some(secret) = me.secret.take() {
            me.phrase = Phrase::Held(secret);
            table.insert((), SenValue::borrowed(&me));
        }
        drop(table);
        write.commit();
        Self { db }
    }
    fn me(&self) -> SelfRecord {
        self.db
            .read()
            .open_table(SELF)
            .get(())
            .expect("ledger identity")
            .value()
            .into_owned()
    }
    pub fn device(&self) -> DeviceId {
        self.me().device
    }
    pub fn secret(&self) -> Option<Secret> {
        self.me().phrase.held().map(Secret)
    }
    pub fn pairing(&self) -> Pairing {
        match self.me().phrase {
            Phrase::Held(_) | Phrase::Made(_) => Pairing::Paired,
            Phrase::Unasked => Pairing::Unasked,
            Phrase::Declined => Pairing::Unpaired,
            Phrase::Unverified(_) => Pairing::Unverified,
            Phrase::New => Pairing::New,
        }
    }
    /// Whether the phrase this device holds was made for the user when the
    /// first host's ledger answered, and its words not yet shown to them.
    pub fn phrase_unseen(&self) -> bool {
        matches!(self.me().phrase, Phrase::Made(_))
    }
    /// The user has been shown the phrase's words to write down.
    pub async fn phrase_shown(&self) {
        let mut write = self.db.write().await;
        let mut table = write.open_table(SELF);
        let mut me = table.get(()).expect("ledger identity").value().into_owned();
        if let Phrase::Made(secret) = me.phrase {
            me.phrase = Phrase::Held(secret);
            table.insert((), SenValue::borrowed(&me));
        }
        drop(table);
        write.commit();
    }
    /// The user chose to keep this device to itself, for now: it is not
    /// asked again.
    pub async fn decline(&self) {
        let mut write = self.db.write().await;
        let mut table = write.open_table(SELF);
        let mut me = table.get(()).expect("ledger identity").value().into_owned();
        if me.phrase == Phrase::Unasked {
            me.phrase = Phrase::Declined;
            table.insert((), SenValue::borrowed(&me));
        }
        drop(table);
        write.commit();
    }
    pub fn items(&self, channel: Channel) -> Vec<Item> {
        let read = self.db.read();
        let Some(secret) = self.secret() else {
            return read
                .open_table(UNSENT)
                .iter()
                .flat_map(|(_, entry)| {
                    let entry = entry.value().into_owned();
                    if entry.channel != channel {
                        return Vec::new();
                    }
                    let log = log_id(entry.device, channel);
                    entry
                        .payloads
                        .into_iter()
                        .map(|bytes| Item {
                            log,
                            device: entry.device,
                            channel,
                            bytes,
                        })
                        .collect()
                })
                .collect();
        };
        let key = secret.derive(KEY_CONTEXT);
        let mut items = Vec::new();
        for log in store::lengths(&read).into_keys() {
            let bytes = store::read(&read, log, 0, usize::MAX);
            let mut at = 0;
            while let Some((size, plain)) = seal::open(&key, log, at as u64, &bytes[at..]) {
                let Ok(envelope) = senax_encoder::decode::<Envelope>(&mut plain.as_slice()) else {
                    break;
                };
                if log_id(envelope.device, envelope.channel) != log {
                    break;
                }
                if envelope.channel == channel {
                    items.extend(envelope.payloads.into_iter().map(|bytes| Item {
                        log,
                        device: envelope.device,
                        channel,
                        bytes,
                    }));
                }
                at += size;
            }
        }
        items
    }
    pub async fn append(&self, channel: Channel, payloads: Vec<Vec<u8>>) {
        if payloads.is_empty() {
            return;
        }
        let mut write = self.db.write().await;
        let me = write
            .open_table(SELF)
            .get(())
            .expect("ledger identity")
            .value()
            .into_owned();
        let envelope = Envelope {
            device: me.device,
            channel,
            payloads,
        };
        if let Some(secret) = me.phrase.held() {
            append_sealed(&mut write, Secret(secret), &envelope);
        } else {
            let next = write
                .open_table(UNSENT)
                .iter()
                .next_back()
                .map_or(0, |(key, _)| key.value() + 1);
            write
                .open_table(UNSENT)
                .insert(next, SenValue::borrowed(&envelope));
        }
        write.commit();
    }
    /// Makes a new phrase for a user who has none: nothing another device
    /// wrote may be held, since those devices hold a phrase already.
    pub async fn make_secret(&self) -> anyhow::Result<(Secret, Received)> {
        self.make_phrase(Phrase::Held).await
    }
    /// [`Ledger::make_secret`], kept as `kept` says: shown at once, or
    /// [`Phrase::Made`] for the user to write down later.
    async fn make_phrase(
        &self,
        kept: fn([u8; 16]) -> Phrase,
    ) -> anyhow::Result<(Secret, Received)> {
        let secret = Secret::generate();
        // Its log starts even when it has said nothing, so that a device
        // that pairs later has something to check the phrase against.
        let received = self.keep_secret(secret, true, kept, |write, _| {
            anyhow::ensure!(store::lengths_in(write).is_empty(), NEW_REFUSED);
            Ok(())
        });
        Ok((secret, received.await?))
    }
    /// Takes the phrase the user typed. Every log held is another device's.
    /// Twelve real words can still be the wrong phrase (the checksum misses
    /// one typo in sixteen), and a device that took one could never read
    /// the others, so a phrase must open what they wrote before it is kept.
    pub async fn set_secret(&self, secret: Secret) -> anyhow::Result<Received> {
        self.keep_secret(secret, false, Phrase::Held, |write, key| {
            let held = store::lengths_in(write);
            anyhow::ensure!(
                held.is_empty() || held.keys().any(|log| opens_first_record(write, key, *log)),
                "this phrase does not open what your other devices wrote"
            );
            Ok(())
        })
        .await
    }
    /// Holds the phrase the user typed before any host's ledger answered,
    /// sealing nothing with it until [`Ledger::verify_unverified`] keeps it.
    pub async fn hold_unverified(&self, secret: Secret) -> anyhow::Result<()> {
        let mut write = self.db.write().await;
        let mut table = write.open_table(SELF);
        let mut me = table.get(()).expect("ledger identity").value().into_owned();
        match me.phrase.held() {
            Some(held) => anyhow::ensure!(
                held == secret.0,
                "this device already holds another secret phrase"
            ),
            None => {
                me.phrase = Phrase::Unverified(secret.0);
                table.insert((), SenValue::borrowed(&me));
            }
        }
        drop(table);
        write.commit();
        Ok(())
    }
    /// Holds that the user is new, said before any host's ledger answered:
    /// [`Ledger::verify_unverified`] makes their phrase once one answers
    /// holding nothing.
    pub async fn hold_new(&self) -> anyhow::Result<()> {
        let mut write = self.db.write().await;
        let mut table = write.open_table(SELF);
        let mut me = table.get(()).expect("ledger identity").value().into_owned();
        anyhow::ensure!(
            me.phrase.held().is_none(),
            "this device already holds a secret phrase"
        );
        me.phrase = Phrase::New;
        table.insert((), SenValue::borrowed(&me));
        drop(table);
        write.commit();
        Ok(())
    }
    /// Checks a phrase held unverified against the logs a host lists, once
    /// it holds their first records: it is kept if it opens one of them or
    /// the host lists none, and refused once every first record is held
    /// and none opens. A user who said they are new is given a phrase if
    /// the host lists nothing, and asked again if it lists anything.
    pub async fn verify_unverified(
        &self,
        listed: &BTreeMap<LogId, u64>,
    ) -> anyhow::Result<Verified> {
        let phrase = match self.me().phrase {
            Phrase::Unverified(phrase) => phrase,
            Phrase::New => return self.answer_new(listed).await,
            Phrase::Unasked | Phrase::Declined | Phrase::Held(_) | Phrase::Made(_) => {
                return Ok(Verified::Nothing);
            }
        };
        let secret = Secret(phrase);
        let key = secret.derive(KEY_CONTEXT);
        let mut write = self.db.write().await;
        let mut opens = false;
        let mut waiting = false;
        for log in listed
            .iter()
            .filter(|(_, len)| **len > 0)
            .map(|(log, _)| *log)
        {
            match first_record(&mut write, log) {
                Some(record) => opens |= seal::open(&key, log, 0, &record).is_some(),
                None => waiting = true,
            }
        }
        if !opens && waiting {
            return Ok(Verified::Waiting);
        }
        let listed_any = listed.values().any(|len| *len > 0);
        if listed_any && !opens {
            let mut table = write.open_table(SELF);
            let mut me = table.get(()).expect("ledger identity").value().into_owned();
            me.phrase = Phrase::Unasked;
            table.insert((), SenValue::borrowed(&me));
            drop(table);
            write.commit();
            return Ok(Verified::Refused(secret));
        }
        drop(write);
        Ok(Verified::Kept(
            self.keep_secret(secret, false, Phrase::Held, |_, _| Ok(()))
                .await?,
        ))
    }
    /// The first host's answer to a user who said they are new.
    async fn answer_new(&self, listed: &BTreeMap<LogId, u64>) -> anyhow::Result<Verified> {
        if listed.values().any(|len| *len > 0) {
            let mut write = self.db.write().await;
            let mut table = write.open_table(SELF);
            let mut me = table.get(()).expect("ledger identity").value().into_owned();
            me.phrase = Phrase::Unasked;
            table.insert((), SenValue::borrowed(&me));
            drop(table);
            write.commit();
            return Ok(Verified::Taken);
        }
        let (secret, received) = self.make_phrase(Phrase::Made).await?;
        Ok(Verified::Made(secret, received))
    }
    /// Keeps `secret` once `fits` says it may, and seals with it what this
    /// device said before it held one. With `start_log` its log starts even
    /// when it has said nothing.
    async fn keep_secret(
        &self,
        secret: Secret,
        start_log: bool,
        kept: fn([u8; 16]) -> Phrase,
        fits: impl FnOnce(&mut rho_db::WriteTxn, &[u8; 32]) -> anyhow::Result<()>,
    ) -> anyhow::Result<Received> {
        let mut write = self.db.write().await;
        let mut me = write
            .open_table(SELF)
            .get(())
            .expect("ledger identity")
            .value()
            .into_owned();
        if let Some(held) = me.phrase.held() {
            anyhow::ensure!(
                held == secret.0,
                "this device already holds another secret phrase"
            );
            return Ok(Received::default());
        }
        fits(&mut write, &secret.derive(KEY_CONTEXT))?;
        me.phrase = kept(secret.0);
        write.open_table(SELF).insert((), SenValue::borrowed(&me));
        let pending = take_unsent(&mut write);
        if start_log && pending.is_empty() {
            append_sealed(
                &mut write,
                secret,
                &Envelope {
                    device: me.device,
                    channel: Channel::Facts,
                    payloads: Vec::new(),
                },
            );
        }
        for envelope in pending {
            append_sealed(&mut write, secret, &envelope);
        }
        write.commit();
        let mut received = Received::default();
        for log in self.lengths().keys() {
            let result = self.read_new(*log).await;
            received.items.extend(result.items);
            received.unreadable |= result.unreadable;
        }
        Ok(received)
    }
    pub fn lengths(&self) -> BTreeMap<LogId, u64> {
        store::lengths(&self.db.read())
    }
    /// Up to `max` held bytes of `log` from `at`.
    pub fn bytes_after(&self, log: LogId, at: u64, max: usize) -> Vec<u8> {
        store::read(&self.db.read(), log, at, max)
    }
    /// What this device holds of each log, for a host to send it the
    /// rest: a retired log is held whole, so no host sends it.
    pub fn have(&self) -> BTreeMap<LogId, u64> {
        let mut have = self.lengths();
        have.extend(self.me().retired.into_iter().map(|log| (log, u64::MAX)));
        have
    }
    /// Appends only at the held length. A divergent or retried append changes
    /// nothing. With a phrase, what is appended is opened before it is
    /// kept, in the same write ([`read_on`]): a record that does not open
    /// is never stored. Without one nothing can be opened, and it is kept
    /// to be read, or cut, once the device pairs.
    pub async fn receive(&self, log: LogId, at: u64, bytes: Vec<u8>) -> Received {
        if bytes.is_empty() {
            return Received::default();
        }
        let mut write = self.db.write().await;
        let me = write
            .open_table(SELF)
            .get(())
            .expect("ledger identity")
            .value()
            .into_owned();
        if me.retired.contains(&log) || !store::append(&mut write, log, at, &bytes) {
            return Received::default();
        }
        let received = match me.phrase {
            Phrase::Held(secret) | Phrase::Made(secret) => {
                read_on(&mut write, &Secret(secret).derive(KEY_CONTEXT), log)
            }
            Phrase::Unasked | Phrase::Declined | Phrase::Unverified(_) | Phrase::New => Received {
                needs_key: true,
                ..Received::default()
            },
        };
        write.commit();
        received
    }
    async fn read_new(&self, log: LogId) -> Received {
        let Some(secret) = self.secret() else {
            return Received {
                needs_key: true,
                ..Received::default()
            };
        };
        let mut write = self.db.write().await;
        let received = read_on(&mut write, &secret.derive(KEY_CONTEXT), log);
        write.commit();
        received
    }
    /// Whether anything another device wrote opens with this device's
    /// phrase: until it does, the device has read nothing of theirs, and
    /// may pair again with another phrase ([`Ledger::pair_again`]).
    pub fn reads_others(&self) -> bool {
        let Some(secret) = self.secret() else {
            return false;
        };
        let key = secret.derive(KEY_CONTEXT);
        let own = own_logs(self.device());
        let read = self.db.read();
        store::lengths(&read).keys().any(|log| {
            !own.contains(log)
                && whole_first_record(|from, max| store::read(&read, *log, from, max))
                    .is_some_and(|record| seal::open(&key, *log, 0, &record).is_some())
        })
    }
    /// Pairs a device that holds a phrase none of the other devices' logs
    /// open, such as one made on a first launch before the hosts answered,
    /// with the phrase that does. What it said goes on in logs of a new
    /// identity, sealed with that phrase; its old logs are retired, and
    /// what the other devices wrote is read anew.
    pub async fn pair_again(&self, secret: Secret) -> anyhow::Result<Received> {
        let mut write = self.db.write().await;
        let mut me = write
            .open_table(SELF)
            .get(())
            .expect("ledger identity")
            .value()
            .into_owned();
        let Some(held) = me.phrase.held() else {
            anyhow::bail!("this device holds no phrase to replace");
        };
        if held == secret.0 {
            return Ok(Received::default());
        }
        let (old, new) = (Secret(held).derive(KEY_CONTEXT), secret.derive(KEY_CONTEXT));
        let own = own_logs(me.device);
        let others: Vec<LogId> = store::lengths_in(&mut write)
            .into_keys()
            .filter(|log| !own.contains(log))
            .collect();
        anyhow::ensure!(
            !others
                .iter()
                .any(|log| opens_first_record(&mut write, &old, *log)),
            "this device reads what your other devices wrote already: its phrase is theirs"
        );
        anyhow::ensure!(
            !others.is_empty(),
            "nothing your other devices wrote has arrived yet · pair again once a host answers"
        );
        anyhow::ensure!(
            others
                .iter()
                .any(|log| opens_first_record(&mut write, &new, *log)),
            "this phrase does not open what your other devices wrote"
        );
        // What this device said, as it said it, from its own logs.
        let mut said = Vec::new();
        for log in own {
            let bytes = store::read_in(&mut write, log, 0, usize::MAX);
            let mut at = 0;
            while let Some((size, envelope)) = open_envelope(&old, log, at as u64, &bytes[at..]) {
                said.push(envelope);
                at += size;
            }
            store::truncate(&mut write, log, 0);
            write.open_table(READ).remove(log.0);
            if !me.retired.contains(&log) {
                me.retired.push(log);
            }
        }
        for log in &others {
            write.open_table(READ).remove(log.0);
        }
        let mut id = [0; 16];
        rand::TryRng::try_fill_bytes(&mut rand::rngs::SysRng, &mut id).expect("system entropy");
        me.device = DeviceId(id);
        me.phrase = Phrase::Held(secret.0);
        write.open_table(SELF).insert((), SenValue::borrowed(&me));
        for mut envelope in said
            .into_iter()
            .filter(|envelope| !envelope.payloads.is_empty())
        {
            envelope.device = me.device;
            append_sealed(&mut write, secret, &envelope);
        }
        let mut received = Received::default();
        for log in others {
            let read = read_on(&mut write, &new, log);
            received.items.extend(read.items);
            received.unreadable |= read.unreadable;
        }
        write.commit();
        Ok(received)
    }
}

/// This device's own logs, one a channel.
fn own_logs(device: DeviceId) -> [LogId; 2] {
    [
        log_id(device, Channel::Facts),
        log_id(device, Channel::Notes),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_writes_before_key_are_readable_and_sealed_on_key_arrival() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(RhoDb::open(dir.path().join("ledger.redb"))).await;
        ledger
            .append(Channel::Notes, vec![b"unsent".to_vec()])
            .await;
        assert!(ledger.lengths().is_empty());
        assert_eq!(ledger.items(Channel::Notes)[0].bytes, b"unsent");
        ledger.set_secret(Secret::generate()).await.unwrap();
        assert_eq!(ledger.items(Channel::Notes)[0].bytes, b"unsent");
        assert_eq!(ledger.lengths().len(), 1);
    }

    #[tokio::test]
    async fn the_answer_to_whether_to_pair_outlives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.redb");
        let ledger = Ledger::open(RhoDb::open(&path)).await;
        assert_eq!(ledger.pairing(), Pairing::Unasked);
        ledger.decline().await;
        assert_eq!(ledger.pairing(), Pairing::Unpaired);
        drop(ledger);
        let ledger = Ledger::open(RhoDb::open(&path)).await;
        assert_eq!(ledger.pairing(), Pairing::Unpaired);
        let secret = ledger.set_secret(Secret::generate()).await.map(|_| ());
        assert!(secret.is_ok());
        ledger.decline().await;
        assert_eq!(
            ledger.pairing(),
            Pairing::Paired,
            "declining unpairs nothing"
        );
    }

    #[tokio::test]
    async fn new_said_before_any_host_answers_outlives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.redb");
        let ledger = Ledger::open(RhoDb::open(&path)).await;
        ledger.hold_new().await.unwrap();
        drop(ledger);
        let ledger = Ledger::open(RhoDb::open(&path)).await;
        assert_eq!(ledger.pairing(), Pairing::New);
        // The first host lists nothing: the phrase is made, and kept.
        let Verified::Made(secret, _) = ledger.verify_unverified(&BTreeMap::new()).await.unwrap()
        else {
            panic!("made on an empty answer")
        };
        assert!(ledger.secret() == Some(secret));
        assert!(
            matches!(
                ledger.verify_unverified(&BTreeMap::new()).await.unwrap(),
                Verified::Nothing
            ),
            "made once"
        );
        assert!(
            ledger.hold_new().await.is_err(),
            "a paired device is not new"
        );
    }

    /// The row as builds before [`Phrase`] wrote it.
    mod old {
        use super::*;

        #[derive(Clone, Debug, Encode, Decode)]
        pub struct SelfRecord {
            pub device: DeviceId,
            pub secret: Option<[u8; 16]>,
            pub clock: (u64, u32),
            pub seq: u64,
            pub since_base: u32,
        }
    }

    #[tokio::test]
    async fn a_phrase_an_older_build_kept_is_still_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.redb");
        async fn written_by_old_build(path: &std::path::Path, secret: Option<[u8; 16]>) -> Ledger {
            let db = RhoDb::open(path);
            let table: TableDefinition<(), Sen<old::SelfRecord>> =
                TableDefinition::new("ledger_self_v1");
            let mut write = db.write().await;
            write.open_table(table).insert(
                (),
                SenValue::borrowed(&old::SelfRecord {
                    device: DeviceId([3; 16]),
                    secret,
                    clock: (5, 1),
                    seq: 2,
                    since_base: 0,
                }),
            );
            write.commit();
            Ledger::open(db).await
        }
        let secret = Secret::generate();
        let ledger = written_by_old_build(&path, Some(secret.0)).await;
        assert_eq!(ledger.device(), DeviceId([3; 16]));
        assert!(ledger.secret() == Some(secret));
        assert_eq!(ledger.pairing(), Pairing::Paired);
        drop(ledger);
        let ledger = Ledger::open(RhoDb::open(&path)).await;
        assert!(
            ledger.secret() == Some(secret),
            "and after it is written anew"
        );
        drop(ledger);
        std::fs::remove_file(&path).unwrap();
        // One without a phrase was never asked.
        assert_eq!(
            written_by_old_build(&path, None).await.pairing(),
            Pairing::Unasked
        );
    }

    /// A record that does not open is never kept: it and everything after
    /// it are cut, what came before is read, and the log grows on from the
    /// cut when a host that holds it right sends the rest.
    #[tokio::test]
    async fn a_bad_record_is_cut_and_the_log_grows_on_from_a_good_copy() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(RhoDb::open(dir.path().join("ledger.redb"))).await;
        let secret = Secret::generate();
        ledger.set_secret(secret).await.unwrap();
        let other = DeviceId([7; 16]);
        let log = log_id(other, Channel::Facts);
        let key = secret.derive(KEY_CONTEXT);
        let sealed = |at: usize, words: &[u8]| {
            let plain = senax_encoder::encode(&Envelope {
                device: other,
                channel: Channel::Facts,
                payloads: vec![words.to_vec()],
            })
            .unwrap();
            seal::seal(&key, log, at as u64, &plain)
        };
        let first = sealed(0, b"first");
        let mut bad = sealed(first.len(), b"second");
        *bad.last_mut().unwrap() ^= 1;
        let trailing = sealed(first.len() + bad.len(), b"third");
        let mut poisoned = first.clone();
        poisoned.extend(&bad);
        poisoned.extend(&trailing);

        let received = ledger.receive(log, 0, poisoned).await;
        assert!(received.unreadable);
        assert_eq!(received.items.len(), 1);
        assert_eq!(
            ledger.lengths()[&log],
            first.len() as u64,
            "only what opens is held"
        );

        // Another host's copy, right where the bad one went wrong.
        let second = sealed(first.len(), b"second");
        let third = sealed(first.len() + second.len(), b"third");
        let mut rest = second.clone();
        rest.extend(&third);
        let received = ledger.receive(log, first.len() as u64, rest).await;
        assert!(!received.unreadable);
        let words: Vec<_> = ledger
            .items(Channel::Facts)
            .into_iter()
            .filter(|item| item.log == log)
            .map(|item| item.bytes)
            .collect();
        assert_eq!(
            words,
            [b"first".to_vec(), b"second".to_vec(), b"third".to_vec()]
        );
    }

    /// Half a record waits for the rest; a length no record has is cut at
    /// once rather than waited on.
    #[tokio::test]
    async fn half_a_record_waits_and_a_record_too_long_to_be_one_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(RhoDb::open(dir.path().join("ledger.redb"))).await;
        let secret = Secret::generate();
        ledger.set_secret(secret).await.unwrap();
        let other = DeviceId([8; 16]);
        let log = log_id(other, Channel::Facts);
        let plain = senax_encoder::encode(&Envelope {
            device: other,
            channel: Channel::Facts,
            payloads: vec![b"whole".to_vec()],
        })
        .unwrap();
        let record = seal::seal(&secret.derive(KEY_CONTEXT), log, 0, &plain);
        let (head, tail) = record.split_at(100);
        let received = ledger.receive(log, 0, head.to_vec()).await;
        assert!(!received.unreadable && received.items.is_empty());
        assert_eq!(ledger.lengths()[&log], 100, "half a record is held");
        let received = ledger.receive(log, 100, tail.to_vec()).await;
        assert_eq!(received.items.len(), 1);

        let at = record.len() as u64;
        let mut huge = u32::MAX.to_le_bytes().to_vec();
        huge.extend([0; 60]);
        let received = ledger.receive(log, at, huge).await;
        assert!(received.unreadable);
        assert_eq!(ledger.lengths()[&log], at);
    }

    /// A device that made its own phrase before the hosts answered, and
    /// has read nothing another device wrote, pairs again with theirs:
    /// what it said goes on under a new identity sealed with that phrase,
    /// its old logs are never fetched again, and what the others wrote
    /// opens.
    #[tokio::test]
    async fn a_device_that_read_nothing_of_the_others_pairs_again() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(RhoDb::open(dir.path().join("ledger.redb"))).await;
        let (mine, _) = ledger.make_secret().await.unwrap();
        ledger
            .append(Channel::Facts, vec![b"said alone".to_vec()])
            .await;
        let theirs = Secret::generate();
        let phone = DeviceId([5; 16]);
        let phone_log = log_id(phone, Channel::Facts);
        let plain = senax_encoder::encode(&Envelope {
            device: phone,
            channel: Channel::Facts,
            payloads: vec![b"said on the phone".to_vec()],
        })
        .unwrap();
        let record = seal::seal(&theirs.derive(KEY_CONTEXT), phone_log, 0, &plain);
        // Sealed with another phrase: unreadable, but its first record is
        // kept to check a phrase against.
        assert!(
            ledger
                .receive(phone_log, 0, record.clone())
                .await
                .unreadable
        );
        assert!(!ledger.reads_others());
        let old = ledger.device();
        let old_logs = own_logs(old);

        let typo = Secret::generate();
        assert!(
            ledger.pair_again(typo).await.is_err(),
            "another phrase opens nothing"
        );
        assert!(ledger.secret() == Some(mine), "and changes nothing");

        let received = ledger.pair_again(theirs).await.unwrap();
        assert_eq!(received.items.len(), 1);
        assert!(ledger.secret() == Some(theirs));
        assert!(ledger.reads_others());
        assert_ne!(ledger.device(), old);
        let lengths = ledger.lengths();
        assert!(old_logs.iter().all(|log| !lengths.contains_key(log)));
        assert!(old_logs.iter().all(|log| ledger.have()[log] == u64::MAX));
        let mut words: Vec<_> = ledger
            .items(Channel::Facts)
            .into_iter()
            .map(|item| item.bytes)
            .collect();
        words.sort();
        assert_eq!(
            words,
            [b"said alone".to_vec(), b"said on the phone".to_vec()]
        );
        // What its old identity left on a host comes back as nothing.
        let stale = seal::seal(&mine.derive(KEY_CONTEXT), old_logs[0], 0, &plain);
        assert!(ledger.receive(old_logs[0], 0, stale).await.items.is_empty());
        assert!(!ledger.lengths().contains_key(&old_logs[0]));

        assert!(
            ledger.pair_again(Secret::generate()).await.is_err(),
            "a device that reads the others keeps their phrase"
        );
    }
}

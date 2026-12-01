//! Logs as hosts and devices keep them: each append is its own row, so an
//! append writes only the bytes it adds.
use std::collections::BTreeMap;

use redb::{AccessGuard, TableDefinition};
use rho_db::{ReadTxn, WriteTxn};

use crate::protocol::LogId;

/// `(log, offset)` → the bytes appended at that offset.
const ROWS: TableDefinition<([u8; 16], u64), &[u8]> = TableDefinition::new("ledger_log_rows_v3");
const LENGTHS: TableDefinition<[u8; 16], u64> = TableDefinition::new("ledger_log_lengths_v3");

pub fn open(write: &mut WriteTxn) {
    write.open_table(ROWS);
    write.open_table(LENGTHS);
}

pub fn lengths(read: &ReadTxn) -> BTreeMap<LogId, u64> {
    read.open_table(LENGTHS)
        .iter()
        .map(|(log, length)| (LogId(log.value()), length.value()))
        .collect()
}

/// [`lengths`], inside a write.
pub fn lengths_in(write: &mut WriteTxn) -> BTreeMap<LogId, u64> {
    write
        .open_table(LENGTHS)
        .iter()
        .map(|(log, length)| (LogId(log.value()), length.value()))
        .collect()
}

/// How long `log` is, inside a write.
pub fn length_in(write: &mut WriteTxn, log: LogId) -> u64 {
    write
        .open_table(LENGTHS)
        .get(log.0)
        .map_or(0, |length| length.value())
}

/// Appends only at the held length; anything else changes nothing and
/// says so.
pub fn append(write: &mut WriteTxn, log: LogId, at: u64, bytes: &[u8]) -> bool {
    let mut lengths = write.open_table(LENGTHS);
    if lengths.get(log.0).map_or(0, |length| length.value()) != at {
        return false;
    }
    if bytes.is_empty() {
        return true;
    }
    lengths.insert(log.0, at + bytes.len() as u64);
    drop(lengths);
    write.open_table(ROWS).insert((log.0, at), bytes);
    true
}

/// Cuts `log` back to its first `length` bytes; a log cut to nothing is
/// held no more.
pub fn truncate(write: &mut WriteTxn, log: LogId, length: u64) {
    let held = length_in(write, log);
    if length >= held {
        return;
    }
    let mut rows = write.open_table(ROWS);
    let cut: Vec<(u64, Vec<u8>)> = rows
        .range((log.0, 0)..=(log.0, u64::MAX))
        .map(|(key, bytes)| (key.value().1, bytes.value().to_vec()))
        .filter(|(at, bytes)| at + bytes.len() as u64 > length)
        .collect();
    for (at, bytes) in cut {
        rows.remove((log.0, at));
        if at < length {
            let kept = usize::try_from(length - at).expect("a row's length fits");
            rows.insert((log.0, at), &bytes[..kept]);
        }
    }
    drop(rows);
    let mut lengths = write.open_table(LENGTHS);
    match length {
        0 => lengths.remove(log.0),
        length => lengths.insert(log.0, length),
    };
}

/// Up to `max` bytes of `log` from offset `from`.
pub fn read(read: &ReadTxn, log: LogId, from: u64, max: usize) -> Vec<u8> {
    let rows = read.open_table(ROWS);
    let start = row_start(rows.range((log.0, 0)..=(log.0, from)).next_back(), from);
    gather(rows.range((log.0, start)..=(log.0, u64::MAX)), from, max)
}

/// [`read`], inside a write.
pub fn read_in(write: &mut WriteTxn, log: LogId, from: u64, max: usize) -> Vec<u8> {
    let rows = write.open_table(ROWS);
    let start = row_start(rows.range((log.0, 0)..=(log.0, from)).next_back(), from);
    gather(rows.range((log.0, start)..=(log.0, u64::MAX)), from, max)
}

type Row<'a> = (
    AccessGuard<'a, ([u8; 16], u64)>,
    AccessGuard<'a, &'static [u8]>,
);

fn row_start(row: Option<Row<'_>>, from: u64) -> u64 {
    row.map_or(from, |(key, _)| key.value().1)
}

fn gather<'a>(rows: impl Iterator<Item = Row<'a>>, from: u64, max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for (key, bytes) in rows {
        let at = key.value().1;
        let bytes = bytes.value();
        let skip = usize::try_from(from.saturating_sub(at)).unwrap_or(usize::MAX);
        let Some(rest) = bytes.get(skip..) else {
            continue;
        };
        let take = rest.len().min(max - out.len());
        out.extend_from_slice(&rest[..take]);
        if out.len() == max {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use rho_db::RhoDb;

    use super::*;

    #[tokio::test]
    async fn rows_read_back_across_their_seams_and_only_append_at_the_end() {
        let db = RhoDb::in_memory();
        let log = LogId([1; 16]);
        let mut write = db.write().await;
        open(&mut write);
        assert!(append(&mut write, log, 0, b"abc"));
        assert!(append(&mut write, log, 3, b"defg"));
        assert!(
            !append(&mut write, log, 3, b"xx"),
            "a stale append is refused"
        );
        assert!(!append(&mut write, log, 9, b"xx"), "a gap is refused");
        write.commit();
        let txn = db.read();
        assert_eq!(lengths(&txn), BTreeMap::from([(log, 7)]));
        assert_eq!(read(&txn, log, 0, usize::MAX), b"abcdefg");
        assert_eq!(read(&txn, log, 2, 3), b"cde");
        assert_eq!(read(&txn, log, 7, usize::MAX), b"");
        assert_eq!(read(&txn, LogId([2; 16]), 0, usize::MAX), b"");
    }

    /// A cut inside a row keeps the row's head, one on a seam drops whole
    /// rows, and appends go on from the cut.
    #[tokio::test]
    async fn a_cut_log_reads_and_appends_from_where_it_was_cut() {
        let db = RhoDb::in_memory();
        let (log, other) = (LogId([1; 16]), LogId([2; 16]));
        let mut write = db.write().await;
        open(&mut write);
        assert!(append(&mut write, log, 0, b"abc"));
        assert!(append(&mut write, log, 3, b"defg"));
        assert!(append(&mut write, log, 7, b"hi"));
        assert!(append(&mut write, other, 0, b"xyz"));
        truncate(&mut write, log, 5);
        assert_eq!(length_in(&mut write, log), 5);
        assert_eq!(read_in(&mut write, log, 0, usize::MAX), b"abcde");
        assert_eq!(read_in(&mut write, log, 4, usize::MAX), b"e");
        assert!(!append(&mut write, log, 7, b"zz"), "the old end is gone");
        assert!(append(&mut write, log, 5, b"FG"));
        assert_eq!(read_in(&mut write, log, 0, usize::MAX), b"abcdeFG");
        truncate(&mut write, log, 3);
        assert_eq!(read_in(&mut write, log, 0, usize::MAX), b"abc");
        truncate(&mut write, log, 9);
        assert_eq!(
            length_in(&mut write, log),
            3,
            "a cut past the end changes nothing"
        );
        truncate(&mut write, log, 0);
        write.commit();
        let txn = db.read();
        assert_eq!(
            lengths(&txn),
            BTreeMap::from([(other, 3)]),
            "a log cut to nothing is not held; the others stay"
        );
        assert_eq!(read(&txn, log, 0, usize::MAX), b"");
    }
}

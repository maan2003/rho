//! Where the reader left each thread (`chat.Thread.open`): its focus and
//! scroll, with how far the thread read when the user last had it in
//! view. Kept on this device, so a restart opens a thread where it was
//! left, as `q` and `tab` do.
//!
//! Each thread's row is rewritten as the reader settles in it, and as its
//! screen goes. A row this build cannot read, which another build wrote,
//! opens its thread as one never left.

use std::collections::HashMap;

use dioxus_native::prelude::*;
use redb::{TableDefinition, TableHandle as _};
use rho_db::{Lenient, RhoDb, Sen, SenValue};
use rho_dealer::Address;
use rho_gui_frame::Frame;
use rho_gui_reading::Left;

use crate::key::ThreadKey;

const LEFTS: TableDefinition<&str, Sen<Kept>> = TableDefinition::new("gui_chat_thread_left_v1");
/// [`LEFTS`] as it is read: a row this build cannot read is none.
const LEFTS_READ: TableDefinition<&str, Lenient<Kept>> =
    TableDefinition::new("gui_chat_thread_left_v1");

/// One thread's row.
#[derive(Clone, Debug, PartialEq, senax_encoder::Encode, senax_encoder::Decode)]
struct Kept {
    /// How far the thread read when the user last had it in view.
    through: u64,
    left: Left,
}

/// Every thread's, by its address.
#[derive(Clone, Copy)]
pub(crate) struct Lefts(CopyValue<HashMap<ThreadKey, (u64, Left)>>);

impl Lefts {
    /// What the window before this one left.
    pub(crate) fn load(db: &RhoDb) -> Self {
        Self(CopyValue::new(read(db)))
    }

    /// Where the reader left `key`, and how far it read then.
    pub(crate) fn get(self, key: ThreadKey) -> Option<(u64, Left)> {
        self.0.peek().get(&key).cloned()
    }

    /// The reader is at `left` in `key`, which read `through`: kept, on
    /// the disk too, unless it is where it was.
    pub(crate) fn keep(mut self, frame: Frame, key: ThreadKey, through: u64, left: Left) {
        let now = (through, left);
        if self.0.peek().get(&key) == Some(&now) {
            return;
        }
        self.0.write().insert(key, now.clone());
        let (through, left) = now;
        write(
            frame.db(),
            frame.runtime(),
            key.address(),
            Kept { through, left },
        );
    }
}

fn read(db: &RhoDb) -> HashMap<ThreadKey, (u64, Left)> {
    let read = db.read();
    if !read.has_table(LEFTS_READ.name()) {
        return HashMap::new();
    }
    read.open_table(LEFTS_READ)
        .iter()
        .filter_map(|(address, kept)| {
            let key = ThreadKey::from_address(&Address::parse(address.value())?)?;
            let kept = kept.value()?;
            Some((key, (kept.through, kept.left)))
        })
        .collect()
}

/// Writes `kept` without the key that moved the reader waiting for the
/// disk.
fn write(db: RhoDb, runtime: tokio::runtime::Handle, address: Address, kept: Kept) {
    runtime.spawn(async move {
        let mut write = db.write().await;
        write
            .open_table(LEFTS)
            .insert(address.to_string().as_str(), SenValue::borrowed(&kept));
        write.commit();
    });
}

#[cfg(test)]
mod tests {
    use rho_chat::ThreadId;
    use rho_dealer::Addressed as _;

    use super::*;

    /// A row another build wrote, which this one cannot read, and a row
    /// for an address that is no thread, open nothing.
    #[test]
    fn rows_this_build_cannot_read_are_none() {
        let db = RhoDb::in_memory();
        /// What another build might keep under the same name.
        #[derive(Debug, senax_encoder::Encode, senax_encoder::Decode)]
        struct Kept {
            focus: Vec<String>,
        }
        let other: TableDefinition<&str, Sen<Kept>> = TableDefinition::new(LEFTS.name());
        let thread = ThreadId {
            host: rho_agent_types::EndpointId([7; 32]),
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(4)),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut write = db.write().await;
            let mut table = write.open_table(other);
            let kept = Kept {
                focus: vec!["m7".into()],
            };
            for address in [thread.address().to_string().as_str(), "desk:"] {
                table.insert(address, SenValue::borrowed(&kept));
            }
            drop(table);
            write.commit();
        });
        assert!(read(&db).is_empty());
    }

    /// A thread's row reads back by its address; a row of no thread is
    /// none.
    #[test]
    fn a_kept_row_reads_back_by_its_thread() {
        let db = RhoDb::in_memory();
        let thread = ThreadKey::Remote(ThreadId {
            host: rho_agent_types::EndpointId([7; 32]),
            message: rho_agent_types::MessageId(rho_agent_types::ChatSeq(4)),
        });
        // A `Left` as the reader encodes one, focus on message 7.
        #[derive(senax_encoder::Encode, senax_encoder::Decode)]
        struct Left {
            focus: rho_gui_reading::Focus,
            scrolled: f64,
            held: Option<(String, f64)>,
        }
        let left = Left {
            focus: rho_gui_reading::Focus::On("m7".into()),
            scrolled: 420.5,
            held: Some(("m7".into(), 12.0)),
        };
        let left: rho_gui_reading::Left =
            senax_encoder::decode(&mut &senax_encoder::encode(&left).unwrap()[..]).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for (address, through) in [(thread.address(), 9), (Address::new("desk", ""), 3)] {
            let kept = super::Kept {
                through,
                left: left.clone(),
            };
            runtime.block_on(async {
                let mut write = db.write().await;
                write
                    .open_table(LEFTS)
                    .insert(address.to_string().as_str(), SenValue::borrowed(&kept));
                write.commit();
            });
        }
        let read = read(&db);
        assert_eq!(read.len(), 1);
        assert_eq!(read.get(&thread), Some(&(9, left)));
    }
}

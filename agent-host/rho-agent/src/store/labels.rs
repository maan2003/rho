//! The labels on this host and the threads that carry them, folded from
//! the chat log in the commit that appends each
//! [`ChatEvent::Label`](rho_agent_types::ChatEvent::Label),
//! [`ChatEvent::LabelRenamed`](rho_agent_types::ChatEvent::LabelRenamed) or
//! [`ChatEvent::Tagged`](rho_agent_types::ChatEvent::Tagged). Every device
//! folds the same events, so the index here is only how the host answers
//! quickly what binds where.
//!
//! Beside them is what each start asked for, which is no event: the
//! directives its words named, kept so a reply to its refusal can retry
//! with its own over them, which attempts are done, so a resend after a
//! lost answer never starts one twice, and which still run, so a host that
//! stopped refuses them rather than leave them hanging.

use redb::TableDefinition;
use rho_agent_types::{ChatSeq, Directives, LabelBinding, LabelName, MessageId};
use rho_db::{ReadTxn, Sen, SenValue, WriteTxn};

/// What each live label binds, by its name.
const LABELS: TableDefinition<&str, Sen<LabelBinding>> = TableDefinition::new("chat_labels");
/// The labels each thread carries, by its root, in the order put on it.
const TAGS: TableDefinition<u64, Sen<Vec<LabelName>>> = TableDefinition::new("chat_thread_labels");
/// `(label, thread)`: the threads that carry each label.
const CARRIERS: TableDefinition<(&str, u64), ()> = TableDefinition::new("chat_label_threads");
/// What each start's words named beside their labels, by the thread's
/// root, with any retry's over them.
const STARTS: TableDefinition<u64, Sen<Directives>> = TableDefinition::new("chat_thread_starts");
/// The attempts, a thread's opening words or a retry's, that are done:
/// set in the commit that joins their agents, or once a fresh agent or the
/// refusal is recorded, so a lost answer never starts one twice.
const STARTED: TableDefinition<u64, ()> = TableDefinition::new("chat_starts_done");
/// The attempts logged and not yet done, by the attempt, with the thread
/// each starts and the name the user's device gave the host: a host that
/// stopped refuses them when it starts again.
const RUNNING: TableDefinition<u64, (u64, &str)> = TableDefinition::new("chat_starts_running");

/// A start attempt logged and not yet done: `attempt`, the thread's
/// opening words or a retry's, starts `thread`, and a refusal names the
/// host as `host_label`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningStart {
    pub thread: MessageId,
    pub attempt: MessageId,
    pub host_label: String,
}

pub trait LabelRead {
    fn label(&self, name: &LabelName) -> Option<LabelBinding>;
    /// Every live label, by name.
    fn labels(&self) -> Vec<(LabelName, LabelBinding)>;
    fn thread_labels(&self, thread: MessageId) -> Vec<LabelName>;
    /// The threads that carry `name`, oldest first.
    fn labeled(&self, name: &LabelName) -> Vec<MessageId>;
    /// What a thread's start named, if the host started it.
    fn start_directives(&self, thread: MessageId) -> Option<Directives>;
    fn start_done(&self, attempt: MessageId) -> bool;
    /// Every attempt logged and not yet done.
    fn running_starts(&self) -> Vec<RunningStart>;
}

impl LabelRead for ReadTxn {
    fn label(&self, name: &LabelName) -> Option<LabelBinding> {
        self.open_table(LABELS)
            .get(name.as_str())
            .map(|row| row.value().into_owned())
    }

    fn labels(&self) -> Vec<(LabelName, LabelBinding)> {
        self.open_table(LABELS)
            .iter()
            .map(|(name, binding)| (stored_name(name.value()), binding.value().into_owned()))
            .collect()
    }

    fn thread_labels(&self, thread: MessageId) -> Vec<LabelName> {
        self.open_table(TAGS)
            .get(thread.0.0)
            .map(|row| row.value().into_owned())
            .unwrap_or_default()
    }

    fn labeled(&self, name: &LabelName) -> Vec<MessageId> {
        self.open_table(CARRIERS)
            .range((name.as_str(), 0)..=(name.as_str(), u64::MAX))
            .map(|(key, _)| MessageId(ChatSeq(key.value().1)))
            .collect()
    }

    fn start_directives(&self, thread: MessageId) -> Option<Directives> {
        self.open_table(STARTS)
            .get(thread.0.0)
            .map(|row| row.value().into_owned())
    }

    fn start_done(&self, attempt: MessageId) -> bool {
        self.open_table(STARTED).get(attempt.0.0).is_some()
    }

    fn running_starts(&self) -> Vec<RunningStart> {
        self.open_table(RUNNING)
            .iter()
            .map(|(attempt, row)| {
                let (thread, host_label) = row.value();
                RunningStart {
                    thread: MessageId(ChatSeq(thread)),
                    attempt: MessageId(ChatSeq(attempt.value())),
                    host_label: host_label.to_owned(),
                }
            })
            .collect()
    }
}

/// A name the index wrote, which was a label's when it did.
fn stored_name(name: &str) -> LabelName {
    LabelName::kept(name).expect("the index holds label names")
}

pub trait LabelWrite {
    fn init_label_tables(&mut self);
    /// The binding the index holds, read in this write.
    fn held_label(&mut self, name: &LabelName) -> Option<LabelBinding>;
    /// Every label the index holds, read in this write.
    fn held_labels(&mut self) -> Vec<(LabelName, LabelBinding)>;
    fn held_thread_labels(&mut self, thread: MessageId) -> Vec<LabelName>;
    /// Folds a logged `Label`: a binding, or none, which takes the label
    /// off every thread.
    fn index_label(&mut self, name: &LabelName, binding: Option<&LabelBinding>);
    /// Folds a logged `LabelRenamed`: the binding and every thread's tag
    /// move to the new name.
    fn index_label_renamed(&mut self, from: &LabelName, to: &LabelName);
    /// Folds a logged `Tagged`: the thread's labels, whole.
    fn index_tagged(&mut self, thread: MessageId, labels: &[LabelName]);
    /// What a thread's start names from now on.
    fn record_start(&mut self, thread: MessageId, directives: &Directives);
    /// Logs `start` as running until [`Self::complete_start`].
    fn begin_start(&mut self, start: &RunningStart);
    fn complete_start(&mut self, attempt: MessageId);
}

impl LabelWrite for WriteTxn {
    fn init_label_tables(&mut self) {
        self.open_table(LABELS);
        self.open_table(TAGS);
        self.open_table(CARRIERS);
        self.open_table(STARTS);
        self.open_table(STARTED);
        self.open_table(RUNNING);
    }

    fn held_label(&mut self, name: &LabelName) -> Option<LabelBinding> {
        self.open_table(LABELS)
            .get(name.as_str())
            .map(|row| row.value().into_owned())
    }

    fn held_labels(&mut self) -> Vec<(LabelName, LabelBinding)> {
        self.open_table(LABELS)
            .iter()
            .map(|(name, binding)| (stored_name(name.value()), binding.value().into_owned()))
            .collect()
    }

    fn held_thread_labels(&mut self, thread: MessageId) -> Vec<LabelName> {
        self.open_table(TAGS)
            .get(thread.0.0)
            .map(|row| row.value().into_owned())
            .unwrap_or_default()
    }

    fn index_label(&mut self, name: &LabelName, binding: Option<&LabelBinding>) {
        match binding {
            Some(binding) => {
                self.open_table(LABELS)
                    .insert(name.as_str(), SenValue::borrowed(binding));
            }
            None => {
                self.open_table(LABELS).remove(name.as_str());
                for thread in carriers(self, name) {
                    let mut labels = self.held_thread_labels(thread);
                    labels.retain(|label| label != name);
                    self.index_tagged(thread, &labels);
                }
            }
        }
    }

    fn index_label_renamed(&mut self, from: &LabelName, to: &LabelName) {
        let binding = self
            .open_table(LABELS)
            .remove(from.as_str())
            .map(|binding| binding.value().into_owned());
        if let Some(binding) = binding {
            self.open_table(LABELS)
                .insert(to.as_str(), SenValue::borrowed(&binding));
        }
        for thread in carriers(self, from) {
            let mut labels = Vec::new();
            for label in self.held_thread_labels(thread) {
                let label = if label == *from { to.clone() } else { label };
                if !labels.contains(&label) {
                    labels.push(label);
                }
            }
            self.index_tagged(thread, &labels);
        }
    }

    fn index_tagged(&mut self, thread: MessageId, labels: &[LabelName]) {
        let held = self.held_thread_labels(thread);
        let mut carriers = self.open_table(CARRIERS);
        for label in &held {
            carriers.remove((label.as_str(), thread.0.0));
        }
        for label in labels {
            carriers.insert((label.as_str(), thread.0.0), ());
        }
        drop(carriers);
        let mut tags = self.open_table(TAGS);
        if labels.is_empty() {
            tags.remove(thread.0.0);
        } else {
            tags.insert(thread.0.0, SenValue::borrowed(&labels.to_vec()));
        }
    }

    fn record_start(&mut self, thread: MessageId, directives: &Directives) {
        self.open_table(STARTS)
            .insert(thread.0.0, SenValue::borrowed(directives));
    }

    fn begin_start(&mut self, start: &RunningStart) {
        self.open_table(RUNNING).insert(
            start.attempt.0.0,
            (start.thread.0.0, start.host_label.as_str()),
        );
    }

    fn complete_start(&mut self, attempt: MessageId) {
        self.open_table(STARTED).insert(attempt.0.0, ());
        self.open_table(RUNNING).remove(attempt.0.0);
    }
}

fn carriers(write: &mut WriteTxn, name: &LabelName) -> Vec<MessageId> {
    write
        .open_table(CARRIERS)
        .range((name.as_str(), 0)..=(name.as_str(), u64::MAX))
        .map(|(key, _)| MessageId(ChatSeq(key.value().1)))
        .collect()
}

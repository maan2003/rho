//! What the work is called on every screen and prompt about it
//! (`agents.An agent is labour, not a colleague`): `<label> · <thread
//! subject>`, read from the thread the work is for and its primary label,
//! such as `rho · Flaky clock test`, or `<label>` alone for the workset of
//! a swarm's standing agent, which works on every thread put under its
//! label. An agent's short code follows only where it tells two agents of
//! one workset apart.

use crate::address::Part;

/// What one agent's work is called, as the chat log and the directory say
/// it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkName {
    /// The primary label of the thread, `rho` or `rho@lab`, or the swarm
    /// label of a standing agent; none for a thread with no label, or
    /// before the chat log is read.
    pub label: Option<String>,
    /// The subject of the thread the work is for; none until the log says.
    pub subject: Option<String>,
    /// The agent's short code, `eng-q9tz`.
    pub code: String,
    /// The work is a swarm's standing agent's: it has no one subject.
    pub swarm: bool,
    /// Another agent works in the same workset.
    pub shared: bool,
}

impl WorkName {
    /// The agent: its work, with its code after it in a shared workset.
    pub fn agent(&self) -> String {
        let mut label = self.work();
        if self.shared && (self.subject.is_some() || self.swarm && self.label.is_some()) {
            label.push_str(" · ");
            label.push_str(&self.code);
        }
        label
    }

    /// The workset, and its tools: the work alone, never an agent's code
    /// while the subject is known.
    pub fn work(&self) -> String {
        if self.swarm
            && let Some(label) = &self.label
        {
            return label.clone();
        }
        match (&self.label, &self.subject) {
            (Some(label), Some(subject)) => format!("{label} · {subject}"),
            (None, Some(subject)) => subject.clone(),
            // The subject is not known yet: the code stands in for it.
            (Some(label), None) => format!("{label} · {}", self.code),
            (None, None) => self.code.clone(),
        }
    }
}

/// A tool of the workset whose work is `work`: `tide · Flaky clock test ·
/// term 0`, `… · desktop browser`.
pub fn tool_title(work: &str, part: &Part) -> String {
    format!("{work} · {part}")
}

/// Gives each of `labels` that another shares its `code`, so a prompt
/// never offers two answers that read the same.
pub fn distinct(labels: &mut [(String, String)]) {
    let repeated: Vec<bool> = labels
        .iter()
        .map(|(label, _)| labels.iter().filter(|(other, _)| other == label).count() > 1)
        .collect();
    for ((label, code), repeated) in labels.iter_mut().zip(repeated) {
        if repeated && !label.ends_with(code.as_str()) {
            label.push_str(" · ");
            label.push_str(code);
        }
    }
}

/// The workset's raw log (`agents.Log`): `tide · Flaky clock test · log`.
pub fn log_title(work: &str) -> String {
    format!("{work} · log")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(label: Option<&str>, subject: Option<&str>, shared: bool) -> WorkName {
        WorkName {
            label: label.map(str::to_owned),
            subject: subject.map(str::to_owned),
            code: "eng-q9tz".into(),
            shared,
            swarm: false,
        }
    }

    fn swarm(shared: bool) -> WorkName {
        WorkName {
            swarm: true,
            ..name(Some("roboman"), Some("Flaky clock test"), shared)
        }
    }

    /// A swarm's standing agent works on every thread put under its
    /// label, so its workset is the label's, whatever thread it last
    /// joined.
    #[test]
    fn a_swarms_workset_is_called_by_its_label_alone() {
        let alone = swarm(false);
        assert_eq!(alone.work(), "roboman");
        assert_eq!(alone.agent(), "roboman");
        let shared = swarm(true);
        assert_eq!(shared.work(), "roboman");
        assert_eq!(shared.agent(), "roboman · eng-q9tz");
        assert_eq!(
            tool_title(&shared.work(), &crate::address::Part::Terminal(1)),
            "roboman · term 1"
        );
        // Before the log names the label, the code stands in.
        let early = WorkName {
            label: None,
            subject: None,
            ..swarm(false)
        };
        assert_eq!(early.work(), "eng-q9tz");
    }

    #[test]
    fn one_agent_is_its_work_and_never_its_code() {
        let alone = name(Some("tide"), Some("Flaky clock test"), false);
        assert_eq!(alone.agent(), "tide · Flaky clock test");
        assert_eq!(alone.work(), "tide · Flaky clock test");
    }

    #[test]
    fn a_shared_workset_tells_its_agents_apart_but_not_its_tools() {
        let shared = name(Some("tide"), Some("Flaky clock test"), true);
        assert_eq!(shared.agent(), "tide · Flaky clock test · eng-q9tz");
        assert_eq!(shared.work(), "tide · Flaky clock test");
    }

    #[test]
    fn the_code_stands_in_for_a_subject_not_known_yet() {
        for shared in [false, true] {
            let early = name(Some("tide"), None, shared);
            assert_eq!(early.agent(), "tide · eng-q9tz", "shared: {shared}");
            assert_eq!(early.work(), "tide · eng-q9tz");
            assert_eq!(name(None, None, shared).agent(), "eng-q9tz");
        }
        assert_eq!(
            name(None, Some("Look at logs"), false).agent(),
            "Look at logs"
        );
    }

    #[test]
    fn tools_and_logs_are_named_by_the_work() {
        use crate::address::Part;
        for shared in [false, true] {
            let work = name(Some("tide"), Some("Flaky clock test"), shared).work();
            assert_eq!(
                tool_title(&work, &Part::Terminal(0)),
                "tide · Flaky clock test · term 0"
            );
            assert_eq!(
                tool_title(&work, &Part::Desktop("browser".into())),
                "tide · Flaky clock test · desktop browser"
            );
            assert_eq!(log_title(&work), "tide · Flaky clock test · log");
        }
    }

    #[test]
    fn repeated_answers_get_their_codes() {
        let mut labels = vec![
            ("tide · Flaky clock test".to_owned(), "eng-aaaa".to_owned()),
            ("tide · Flaky clock test".to_owned(), "eng-bbbb".to_owned()),
            ("reef · Docs".to_owned(), "eng-cccc".to_owned()),
            (
                "tide · Flaky clock test · eng-dddd".to_owned(),
                "eng-dddd".to_owned(),
            ),
        ];
        distinct(&mut labels);
        let labels: Vec<_> = labels.into_iter().map(|(label, _)| label).collect();
        assert_eq!(
            labels,
            [
                "tide · Flaky clock test · eng-aaaa",
                "tide · Flaky clock test · eng-bbbb",
                "reef · Docs",
                "tide · Flaky clock test · eng-dddd",
            ]
        );
    }
}

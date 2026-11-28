//! What the work is called on every screen and prompt about it
//! (`agents.An agent is labour, not a colleague`): `<project> · <thread
//! subject>`, read from the thread the work is for, or `<project>` alone
//! for the workset of the agent that stands for a project (`one` mode),
//! which works on every idea sent to it. An agent's short code follows
//! only where it tells two agents of one workset apart.

use crate::address::Part;

/// What one agent's work is called, as the chat log and the directory say
/// it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkName {
    /// The project's address, `tide` or `tide@lab`; none for work in no
    /// project, or before the chat log is read.
    pub project: Option<String>,
    /// The subject of the thread the work is for; none until the log says.
    pub subject: Option<String>,
    /// The agent's short code, `eng-q9tz`.
    pub code: String,
    /// The work is the project's standing agent's: it has no one subject.
    pub standing: bool,
    /// Another agent works in the same workset.
    pub shared: bool,
}

impl WorkName {
    /// The agent: its work, with its code after it in a shared workset.
    pub fn agent(&self) -> String {
        let mut label = self.work();
        if self.shared && (self.subject.is_some() || self.standing && self.project.is_some()) {
            label.push_str(" · ");
            label.push_str(&self.code);
        }
        label
    }

    /// The workset, and its tools: the work alone, never an agent's code
    /// while the subject is known.
    pub fn work(&self) -> String {
        if self.standing
            && let Some(project) = &self.project
        {
            return project.clone();
        }
        match (&self.project, &self.subject) {
            (Some(project), Some(subject)) => format!("{project} · {subject}"),
            (None, Some(subject)) => subject.clone(),
            // The subject is not known yet: the code stands in for it.
            (Some(project), None) => format!("{project} · {}", self.code),
            (None, None) => self.code.clone(),
        }
    }
}

/// A tool of the workset whose work is `work`: `tide · Flaky clock test ·
/// term 0`, `… · shell`, `… · desktop browser`.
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

/// A transcript's heading (`agents.Transcript`): the subject of its work,
/// then quietly the project, the code of the one agent it is narrowed to
/// when the workset has several, and the runtime the agent thinks with.
/// Where the work runs, its host and folder, is the transcript's to show,
/// not its name's: a folder is often a temporary path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptHeading {
    pub title: String,
    /// What follows the title quietly, in order; never empty words.
    pub context: Vec<String>,
}

pub fn transcript_heading(
    name: &WorkName,
    narrowed: bool,
    runtime: Option<&str>,
) -> TranscriptHeading {
    let (title, project) = match (&name.subject, &name.project) {
        (Some(subject), project) if !name.standing => (subject.clone(), project.clone()),
        (_, Some(project)) => (project.clone(), None),
        (_, None) => (name.code.clone(), None),
    };
    let code = (narrowed && name.shared)
        .then(|| name.code.clone())
        .filter(|code| *code != title);
    let context = [project, code, runtime.map(str::to_owned)]
        .into_iter()
        .flatten()
        .filter(|words| !words.is_empty())
        .collect();
    TranscriptHeading { title, context }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(project: Option<&str>, subject: Option<&str>, shared: bool) -> WorkName {
        WorkName {
            project: project.map(str::to_owned),
            subject: subject.map(str::to_owned),
            code: "eng-q9tz".into(),
            shared,
            standing: false,
        }
    }

    fn standing(shared: bool) -> WorkName {
        WorkName {
            standing: true,
            ..name(Some("tide"), Some("Flaky clock test"), shared)
        }
    }

    /// The standing agent works on every idea of its project, so its
    /// workset is the project's, whatever thread it last joined.
    #[test]
    fn a_standing_workset_is_called_by_its_project_alone() {
        let alone = standing(false);
        assert_eq!(alone.work(), "tide");
        assert_eq!(alone.agent(), "tide");
        let shared = standing(true);
        assert_eq!(shared.work(), "tide");
        assert_eq!(shared.agent(), "tide · eng-q9tz");
        assert_eq!(
            tool_title(&shared.work(), &crate::address::Part::Shell),
            "tide · shell"
        );
        // Before the log names the project, the code stands in.
        let early = WorkName {
            project: None,
            subject: None,
            ..standing(false)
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
    fn tools_and_transcripts_are_named_by_the_work() {
        use crate::address::Part;
        for shared in [false, true] {
            let work = name(Some("tide"), Some("Flaky clock test"), shared).work();
            assert_eq!(
                tool_title(&work, &Part::Terminal(0)),
                "tide · Flaky clock test · term 0"
            );
            assert_eq!(
                tool_title(&work, &Part::Shell),
                "tide · Flaky clock test · shell"
            );
            assert_eq!(
                tool_title(&work, &Part::Desktop("browser".into())),
                "tide · Flaky clock test · desktop browser"
            );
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

    /// The transcript is headed by its subject, project and model, and
    /// never by where it runs: a folder such as `/tmp/rho-workday.x/w` is
    /// no name.
    #[test]
    fn a_transcript_is_headed_by_subject_project_and_model() {
        let heading = |name: &WorkName, narrowed, runtime| {
            let heading = transcript_heading(name, narrowed, runtime);
            std::iter::once(heading.title)
                .chain(heading.context)
                .collect::<Vec<_>>()
        };
        let alone = name(Some("tide"), Some("Flaky clock test"), false);
        assert_eq!(
            heading(&alone, false, Some("opus-high")),
            ["Flaky clock test", "tide", "opus-high"]
        );
        // Narrowed to one of two agents, its code follows the project.
        let shared = name(Some("tide"), Some("Flaky clock test"), true);
        assert_eq!(
            heading(&shared, true, Some("sol-low")),
            ["Flaky clock test", "tide", "eng-q9tz", "sol-low"]
        );
        assert_eq!(
            heading(&shared, false, Some("sol-low")),
            ["Flaky clock test", "tide", "sol-low"]
        );
        assert_eq!(heading(&standing(false), false, None), ["tide"]);
        assert_eq!(
            heading(&name(None, None, false), false, Some("sol-low")),
            ["eng-q9tz", "sol-low"]
        );
    }
}

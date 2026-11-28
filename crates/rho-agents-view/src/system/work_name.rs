//! A transcript's heading, from what its work is called
//! ([`rho_agents_client::work_name`]).

use rho_agents_client::work_name::WorkName;
pub(super) use rho_agents_client::work_name::{distinct, tool_title};
use rho_chat::ui::sheet::Heading;

/// A transcript's heading (`agents.Transcript`): the subject of its work,
/// then quietly the project, the code of the one agent it is narrowed to
/// when the workset has several, and the runtime the agent thinks with.
/// Where the work runs, its host and folder, is the transcript's to show,
/// not its name's: a folder is often a temporary path.
pub(super) fn transcript_heading(
    name: &WorkName,
    narrowed: bool,
    runtime: Option<&str>,
) -> Heading {
    let code = (narrowed && name.shared).then_some(name.code.as_str());
    let heading = match (&name.subject, &name.project) {
        (Some(subject), project) if !name.standing => {
            Heading::new(subject.as_str()).context(project.clone().unwrap_or_default())
        }
        (_, Some(project)) => Heading::new(project.as_str()),
        (_, None) => Heading::new(name.code.as_str()),
    };
    let code = code.filter(|code| *code != heading.title);
    heading
        .context(code.unwrap_or_default())
        .context(runtime.unwrap_or_default())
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

    /// The transcript is headed by its subject, project and model, and
    /// never by where it runs: a folder such as `/tmp/rho-workday.x/w` is
    /// no name.
    #[test]
    fn a_transcript_is_headed_by_subject_project_and_model() {
        let alone = name(Some("tide"), Some("Flaky clock test"), false);
        let heading = transcript_heading(&alone, false, Some("opus-high"));
        assert_eq!(heading.title, "Flaky clock test");
        assert_eq!(heading.context, ["tide", "opus-high"]);
        assert_eq!(heading.text(), "Flaky clock test  tide  opus-high");
        // Narrowed to one of two agents, its code follows the project.
        let shared = name(Some("tide"), Some("Flaky clock test"), true);
        assert_eq!(
            transcript_heading(&shared, true, Some("sol-low")).text(),
            "Flaky clock test  tide  eng-q9tz  sol-low"
        );
        assert_eq!(
            transcript_heading(&shared, false, Some("sol-low")).text(),
            "Flaky clock test  tide  sol-low"
        );
        assert_eq!(
            transcript_heading(&standing(false), false, None).text(),
            "tide"
        );
        assert_eq!(
            transcript_heading(&name(None, None, false), false, Some("sol-low")).text(),
            "eng-q9tz  sol-low"
        );
    }
}

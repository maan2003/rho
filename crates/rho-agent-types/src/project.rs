//! Projects as hosts logged them before labels replaced them
//! (`product/chat.md`, `bet Flat threads with composable :labels`). Only
//! the legacy [`ChatEvent::Project`](crate::ChatEvent::Project) and
//! [`ChatEvent::Standing`](crate::ChatEvent::Standing) events hold these,
//! so old logs decode; the host's one-time migration reads them to make
//! each project a label, and nothing else does.

use senax_encoder::{Decode, Encode, Pack, Unpack};

use crate::{MessageId, RuntimeLabel};

/// A project, named by its anchor: the root of its host's chat that a
/// [`ChatEvent::Project`](crate::ChatEvent::Project) made a project.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode, Pack, Unpack,
)]
pub struct ProjectId(pub MessageId);

/// A repository address or a directory on the host, as the user wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct ProjectPlace(pub String);

impl ProjectPlace {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether it is a repository's address rather than a directory: a
    /// project there cloned it.
    pub fn is_repository(&self) -> bool {
        self.0.starts_with("git@")
            || self.0.split_once("://").is_some_and(|(scheme, _)| {
                !scheme.is_empty()
                    && scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum ProjectMode {
    /// One standing agent read every idea.
    One,
    PerIdea,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct ProjectConfig {
    pub place: ProjectPlace,
    pub mode: ProjectMode,
    pub runtime: RuntimeLabel,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_can_have_a_git_suffix_or_colon_without_becoming_a_repository() {
        for (input, repository) in [
            ("git@github.com:owner/tide.git", true),
            ("ssh://box:2222/owner/strand.git/", true),
            ("https://github.com/owner/tide", true),
            ("/src/box:reef.git/", false),
            ("~/src/tide", false),
        ] {
            let place = ProjectPlace(input.to_owned());
            assert_eq!(place.is_repository(), repository, "{input}");
        }
    }
}

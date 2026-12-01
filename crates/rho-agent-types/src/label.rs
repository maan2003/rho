//! Labels: the one namespace the user names work by in a thread's words,
//! `:rho`, `:roboman`, `:flaky` (`product/chat.md`, `concept Label`).
//!
//! A label lives on a host, which says in its chat log what each binds
//! ([`crate::ChatEvent::Label`]) and which a thread carries
//! ([`crate::ChatEvent::Tagged`]): a repository or directory a fresh
//! agent works in, a standing agent that joins every thread it is put on,
//! or nothing, a plain tag. Labels carry no history of their own; they
//! bind, narrow a search and scope the dealer's focus.
//!
//! Four names are no label: the value directives `:repo`, `:dir`,
//! `:model` and `:host`, which take the next word as their value
//! ([`Directives`]). `:host` is the window's alone: it picks which host a
//! start goes to and never crosses the wire.

use senax_encoder::{Decode, Encode, Pack, Unpack};

use crate::{AgentId, RuntimeLabel};

/// The four value directives, which no label may be called.
pub const DIRECTIVES: [&str; 4] = ["repo", "dir", "model", "host"];

/// A label's name, as the user types it after the `:`: at least
/// [`LabelName::MIN_LEN`] lowercase ASCII letters and digits, with `-`,
/// `_`, `.` and `/` inside (`org/tide`). Validated once, here; `@` is
/// never part of it, as `:rho@lab` is the window's way to say which
/// host's `rho`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode, Pack, Unpack)]
pub struct LabelName(String);

impl LabelName {
    /// The fewest letters a name has: `:p` and `:d` are faces, which no
    /// label may be, as every label a Draft names acts.
    pub const MIN_LEN: usize = 2;

    /// `text` as a new label's name, or why it cannot be one.
    pub fn parse(text: &str) -> Result<Self, String> {
        let name = Self::kept(text)?;
        if name.0.len() < Self::MIN_LEN {
            return Err(format!(
                "{name} is no label: a name has {} letters or more",
                Self::MIN_LEN
            ));
        }
        Ok(name)
    }

    /// `text` as the name of a label made before, which an index, a
    /// place's address or a sealed thread kept: the shape of a name, but
    /// not the length [`LabelName::parse`] asks of a new one, as a label
    /// made when one letter was enough still goes by its name.
    pub fn kept(text: &str) -> Result<Self, String> {
        let name = text.trim();
        if name.is_empty() {
            return Err("a label needs a name".to_owned());
        }
        let inner = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_./".contains(c);
        let edge =
            |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if !edge(name.chars().next()) || !edge(name.chars().last()) || !name.chars().all(inner) {
            return Err(format!(
                "{name} is no label: use lowercase letters, digits, and - _ . / inside"
            ));
        }
        if DIRECTIVES.contains(&name) {
            return Err(format!(":{name} takes a value and is no label"));
        }
        Ok(Self(name.to_owned()))
    }

    /// The names a label for the repository at `repo` may take, the one
    /// to try first first: its basename without `.git`, then `org/name`
    /// for when another label already binds the basename. A name that
    /// cannot be a label, a reserved one among them, is left out, so a
    /// repository called `dir` is only ever `org/dir`.
    pub fn of_repository(repo: &str) -> Vec<Self> {
        let repo = repo.trim().trim_end_matches('/');
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        // The path: after a URL's scheme and authority, or after the
        // `host:` of an scp-like `user@host:path`.
        let path = match repo.split_once("://") {
            Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
            None => match repo.split_once(':') {
                Some((host, path)) if !host.contains('/') => path,
                _ => repo,
            },
        };
        let mut segments = path.rsplit('/').filter(|segment| !segment.is_empty());
        let Some(name) = segments.next().map(str::to_ascii_lowercase) else {
            return Vec::new();
        };
        let org = segments.next().map(str::to_ascii_lowercase);
        [Some(name.clone()), org.map(|org| format!("{org}/{name}"))]
            .into_iter()
            .flatten()
            .filter_map(|name| Self::parse(&name).ok())
            .collect()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for LabelName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a label binds on its host.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub enum LabelBinding {
    /// A repository, by its address or its path on the host: a fresh
    /// agent on a thread with this label works in a clone of it.
    Repo(String),
    /// A directory on the host a fresh agent works in, as it is.
    Dir(String),
    /// A standing agent, a swarm's or an actor's, that joins every thread
    /// put under this label and reads it.
    Swarm(AgentId),
    /// Nothing: a plain tag.
    Tag,
}

/// What the opening words of a thread, or a reply retrying a refused
/// start, say beside its labels: where a fresh agent works and on what
/// model. A reply's directives override those its thread's start was
/// given, one by one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode, Pack, Unpack)]
pub struct Directives {
    /// `:repo <url-or-path>`: a repository to clone, which the host also
    /// keeps as a label for next time.
    pub repo: Option<String>,
    /// `:dir <path>`: a directory on the host.
    pub dir: Option<String>,
    /// `:model <runtime>`.
    pub model: Option<RuntimeLabel>,
}

impl Directives {
    /// These, with each that `over` names in its place. `:repo` and
    /// `:dir` are one workspace: naming either replaces both.
    pub fn overridden_by(&self, over: &Directives) -> Directives {
        let workspace = match over.repo.is_some() || over.dir.is_some() {
            true => over,
            false => self,
        };
        Directives {
            repo: workspace.repo.clone(),
            dir: workspace.dir.clone(),
            model: over.model.clone().or_else(|| self.model.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A retry's `:dir` replaces the start's `:repo`, and its `:repo` the
    /// start's `:dir`; what it does not name stays.
    #[test]
    fn a_retry_names_one_workspace_in_place_of_the_start() {
        let model = RuntimeLabel::parse("sol-high").unwrap();
        let start = Directives {
            repo: Some("git@github.com:org/tide.git".into()),
            dir: None,
            model: Some(model.clone()),
        };
        let dir = Directives {
            dir: Some("~/src/tide".into()),
            ..Directives::default()
        };
        assert_eq!(
            start.overridden_by(&dir),
            Directives {
                repo: None,
                dir: Some("~/src/tide".into()),
                model: Some(model.clone()),
            }
        );
        let repo = Directives {
            repo: Some("org/tide".into()),
            ..Directives::default()
        };
        assert_eq!(
            start.overridden_by(&dir).overridden_by(&repo),
            Directives {
                repo: Some("org/tide".into()),
                dir: None,
                model: Some(model),
            }
        );
        assert_eq!(start.overridden_by(&Directives::default()), start);
    }

    #[test]
    fn a_label_name_is_what_can_follow_a_colon() {
        for good in ["rho", "tide", "org/tide", "a.b-c_d", "x2"] {
            assert_eq!(LabelName::parse(good).unwrap().as_str(), good);
        }
        for bad in [
            "",
            "Rho",
            "rho@lab",
            "-rho",
            "rho/",
            "two words",
            ":rho",
            "repo",
            "dir",
            "model",
            "host",
            "ré",
            "p",
            "7",
        ] {
            assert!(LabelName::parse(bad).is_err(), "{bad}");
        }
    }

    /// A one-letter label made before names had two letters is still
    /// read back, from the wire and from a name an index kept; no new
    /// one is made.
    #[test]
    fn a_one_letter_label_made_before_is_kept_but_never_made() {
        // The encoding is derived, as it was when `p` could be made: these
        // are the bytes an old log holds.
        let old = LabelName::kept("p").unwrap();
        let mut logged = senax_encoder::encode(&old).unwrap();
        assert_eq!(
            senax_encoder::decode::<LabelName>(&mut logged).unwrap(),
            old
        );
        let packed = senax_encoder::pack(&old).unwrap();
        assert_eq!(
            senax_encoder::unpack::<LabelName>(&mut packed.as_ref()).unwrap(),
            old
        );
        // What the echo line says, in plain words: no code ticks.
        assert_eq!(
            LabelName::parse("p"),
            Err("p is no label: a name has 2 letters or more".to_owned())
        );
        assert_eq!(
            LabelName::parse("  "),
            Err("a label needs a name".to_owned())
        );
        assert!(LabelName::kept("P").is_err());
        assert!(LabelName::kept("dir").is_err());
    }

    /// The basename first, then `org/name`, whatever shape the address
    /// has; nothing that cannot follow a colon.
    #[test]
    fn a_repository_is_named_by_its_basename_then_its_org() {
        let names = |repo: &str| {
            LabelName::of_repository(repo)
                .into_iter()
                .map(|name| name.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        for repo in [
            "git@github.com:org/tide.git",
            "https://github.com/org/tide",
            "ssh://box:2222/org/tide.git/",
            "/src/org/tide",
            "~/org/tide",
            "https://github.com/Org/Tide.git",
        ] {
            assert_eq!(names(repo), ["tide", "org/tide"], "{repo}");
        }
        assert_eq!(names("/src/tide"), ["tide", "src/tide"]);
        assert_eq!(names("~/src/tide"), ["tide", "src/tide"]);
        // A host is no org.
        assert_eq!(names("https://github.com/tide"), ["tide"]);
        assert_eq!(names("~/tide"), ["tide"]);
        // A reserved basename keeps only its qualified name.
        assert_eq!(names("git@github.com:org/dir.git"), ["org/dir"]);
        for nothing in [
            "",
            "/",
            "git@github.com:",
            "https://github.com/",
            "https://github.com/org/My Repo",
            "git@github.com:org/tide@lab.git",
            "/src/-",
        ] {
            assert!(names(nothing).is_empty(), "{nothing}: {:?}", names(nothing));
        }
    }

    #[test]
    fn a_retry_overrides_only_what_it_names() {
        let start = Directives {
            repo: Some("git@github.com:org/tide.git".into()),
            dir: None,
            model: Some(RuntimeLabel::parse("sol-high").unwrap()),
        };
        let retry = Directives {
            repo: Some("git@github.com:org/tides.git".into()),
            ..Directives::default()
        };
        let both = start.overridden_by(&retry);
        assert_eq!(both.repo.as_deref(), Some("git@github.com:org/tides.git"));
        assert_eq!(both.model, start.model);
    }
}

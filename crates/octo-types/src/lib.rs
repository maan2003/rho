/// Maximum receive-pack command prefix accepted before pack data is streamed.
pub const MAX_RECEIVE_PACK_COMMAND_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefUpdate {
    pub old: String,
    pub new: String,
    pub reference: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceivePackCommands {
    pub end: usize,
    pub updates: Vec<RefUpdate>,
    /// What the client asked of the server on its first command, such as
    /// `report-status` and `side-band-64k`.
    pub capabilities: Vec<String>,
}

/// Parse the bounded command prefix at the start of a receive-pack request.
///
/// `Ok(None)` means that more bytes are needed.
pub fn parse_receive_pack_commands(input: &[u8]) -> Result<Option<ReceivePackCommands>, String> {
    let mut offset = 0;
    let mut first = true;
    let mut updates = Vec::new();
    let mut capabilities = Vec::new();
    loop {
        if input.len() < offset + 4 {
            return Ok(None);
        }
        let length_text = std::str::from_utf8(&input[offset..offset + 4])
            .map_err(|_| "invalid receive-pack packet length".to_owned())?;
        let length = usize::from_str_radix(length_text, 16)
            .map_err(|_| "invalid receive-pack packet length".to_owned())?;
        if length == 0 {
            return Ok(Some(ReceivePackCommands {
                end: offset + 4,
                updates,
                capabilities,
            }));
        }
        if length < 4 {
            return Err("invalid receive-pack packet length".to_owned());
        }
        if offset.saturating_add(length) > MAX_RECEIVE_PACK_COMMAND_BYTES {
            return Err("git receive-pack command list is too large".to_owned());
        }
        if input.len() < offset + length {
            return Ok(None);
        }
        let mut command = &input[offset + 4..offset + length];
        if command.starts_with(b"shallow ") {
            offset += length;
            continue;
        }
        if command.starts_with(b"push-cert") {
            return Err("Octo does not support signed pushes".to_owned());
        }
        if first {
            let mut parts = command.splitn(2, |byte| *byte == 0);
            command = parts.next().unwrap_or(command);
            if let Some(asked) = parts.next() {
                capabilities = asked
                    .split(|byte| byte.is_ascii_whitespace())
                    .filter(|capability| !capability.is_empty())
                    .map(|capability| String::from_utf8_lossy(capability).into_owned())
                    .collect();
            }
            first = false;
        }
        let command = std::str::from_utf8(command)
            .map_err(|_| "receive-pack command is not UTF-8".to_owned())?
            .trim_end_matches('\n');
        let mut fields = command.split_ascii_whitespace();
        let old = fields
            .next()
            .ok_or_else(|| "invalid receive-pack command".to_owned())?;
        let new = fields
            .next()
            .ok_or_else(|| "invalid receive-pack command".to_owned())?;
        let reference = fields
            .next()
            .ok_or_else(|| "invalid receive-pack command".to_owned())?;
        if fields.next().is_some()
            || !valid_object_id(old)
            || !valid_object_id(new)
            || old.len() != new.len()
            || !valid_git_ref(reference)
        {
            return Err("invalid receive-pack command".to_owned());
        }
        updates.push(RefUpdate {
            old: old.to_owned(),
            new: new.to_owned(),
            reference: reference.to_owned(),
        });
        offset += length;
    }
}

pub fn valid_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether `reference` is a ref Git itself would make: what
/// `git check-ref-format` allows, less control, space and non-ASCII bytes,
/// so names like `refs/tags/@scope/pkg@1.2.3` or `refs/heads/c++#2` pass.
pub fn valid_git_ref(reference: &str) -> bool {
    let Some(suffix) = reference.strip_prefix("refs/") else {
        return false;
    };
    !suffix.is_empty()
        && !suffix.starts_with('.')
        && !suffix.ends_with(['/', '.'])
        && !suffix.contains("..")
        && !suffix.contains("@{")
        && !suffix.contains("//")
        && !suffix
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with(".lock"))
        && suffix.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'@' | b'+' | b'#')
        })
}

/// Whether an agent may push `reference` with the host's GitHub token
/// freely: any valid branch except `main` and `master`.
pub fn agent_pushable_ref(reference: &str) -> bool {
    valid_git_ref(reference)
        && reference
            .strip_prefix("refs/heads/")
            .is_some_and(|branch| !matches!(branch, "main" | "master"))
}

/// Whether pushing `reference` takes a lease the user granted (`allow main
/// pushes`): `main`, `master` and every tag.
pub fn protected_ref(reference: &str) -> bool {
    valid_git_ref(reference)
        && (matches!(reference, "refs/heads/main" | "refs/heads/master")
            || reference.starts_with("refs/tags/"))
}

#[cfg(test)]
mod git_tests {
    use super::*;

    fn packet(reference: &str, capabilities: &str) -> Vec<u8> {
        let payload = format!(
            "0000000000000000000000000000000000000000 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa {reference}\0{capabilities}\n"
        );
        format!("{:04x}{payload}0000", payload.len() + 4).into_bytes()
    }

    #[test]
    fn parses_exact_ref_updates() {
        let input = packet("refs/heads/main", "report-status");
        let commands = parse_receive_pack_commands(&input).unwrap().unwrap();
        assert_eq!(commands.end, input.len());
        assert_eq!(commands.updates[0].reference, "refs/heads/main");
    }

    #[test]
    fn waits_for_a_complete_packet() {
        let input = packet("refs/heads/rho/test", "report-status");
        assert_eq!(parse_receive_pack_commands(&input[..12]).unwrap(), None);
    }

    #[test]
    fn rejects_unsafe_refs() {
        for reference in [
            "refs/heads/../main",
            "refs/heads/a.lock",
            "HEAD",
            "refs/tags/v1@{0}",
            "refs/heads/a b",
            "refs/heads/a~1",
            "refs/heads/a:b",
        ] {
            assert!(
                parse_receive_pack_commands(&packet(reference, "report-status")).is_err(),
                "{reference}"
            );
        }
    }

    /// Scoped package tags and the like are refs Git makes, so they pass.
    #[test]
    fn accepts_at_plus_and_hash() {
        for reference in [
            "refs/tags/@scope/pkg@1.2.3",
            "refs/tags/v1.0.0+build.5",
            "refs/heads/fix#12",
        ] {
            assert!(valid_git_ref(reference), "{reference}");
            assert!(
                parse_receive_pack_commands(&packet(reference, "report-status")).is_ok(),
                "{reference}"
            );
        }
    }

    /// What the client asked for comes from its first command alone.
    #[test]
    fn reads_the_capabilities_of_the_first_command() {
        let input = packet(
            "refs/heads/rho/test",
            "report-status side-band-64k  agent=git/2",
        );
        let commands = parse_receive_pack_commands(&input).unwrap().unwrap();
        assert_eq!(
            commands.capabilities,
            ["report-status", "side-band-64k", "agent=git/2"]
        );
    }

    #[test]
    fn main_master_and_tags_are_protected_and_nothing_else() {
        for reference in [
            "refs/heads/main",
            "refs/heads/master",
            "refs/tags/v1",
            "refs/tags/a/b",
        ] {
            assert!(protected_ref(reference), "free {reference}");
            assert!(!agent_pushable_ref(reference), "pushable {reference}");
        }
        for reference in [
            "refs/heads/mainline",
            "refs/heads/feature/main",
            "refs/heads/Main",
            "refs/notes/commits",
            "refs/tags/../v1",
            "refs/heads/main.lock",
        ] {
            assert!(!protected_ref(reference), "protected {reference}");
        }
    }

    #[test]
    fn agents_push_any_branch_except_main_and_master() {
        for reference in [
            "refs/heads/feature/x",
            "refs/heads/rho/test",
            "refs/heads/main-fix",
            "refs/heads/mainline",
            "refs/heads/feature/main",
            "refs/heads/Main",
        ] {
            assert!(agent_pushable_ref(reference), "refused {reference}");
        }
        for reference in [
            "refs/heads/main",
            "refs/heads/master",
            "refs/heads/",
            "refs/heads/../main",
            "refs/heads//main",
            "refs/heads/main.lock",
            "refs/tags/v1",
            "refs/notes/commits",
            "refs/main",
            "main",
            "HEAD",
        ] {
            assert!(!agent_pushable_ref(reference), "accepted {reference}");
        }
    }
}

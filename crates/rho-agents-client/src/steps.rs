//! What a transcript says of each step, in words: a call's heading, its
//! detail and status, how long it ran, whose message an input handed over,
//! and what a failure was. Every screen of a transcript says the same;
//! this is the one place the words are chosen. Nothing here draws.

use std::ops::Range;
use std::time::Duration;

use crate::protocol::transcript::ArgumentsFormat;
use crate::state::{FailureKind, UiBlock, UiTool, UiToolStatus};

/// What kind of verb heads a call: a command or code that was run, or a
/// tool by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolVerb {
    Shell,
    Name,
}

/// What a failure was, on one line: `can't reach its model sol-high ·
/// retrying ×3 · since 09:12`, or `failed: <first line> · since 09:12`.
/// `clock` is when it began, in the reader's words.
pub fn failure_summary(failure: &FailureKind, text: &str, times: u32, clock: &str) -> String {
    let cluster = if times == 1 {
        String::new()
    } else {
        format!(" ×{times}")
    };
    match failure {
        FailureKind::Retrying { runtime } => {
            let model = runtime.as_ref().map_or_else(
                || "its model".to_owned(),
                |label| format!("its model {label}"),
            );
            let problem = if text.contains("connecting to ") || text.contains("Connection refused")
            {
                format!("can't reach {model}")
            } else {
                format!("{model} did not answer")
            };
            format!("{problem} · retrying{cluster} · since {clock}")
        }
        FailureKind::Stopped => format!("failed: {}{cluster} · since {clock}", preview(text)),
    }
}

/// Strip the model's envelope, not mail text. The visible header comes
/// from the same mail owner as the thread. The fallbacks cover old copies
/// without a corresponding mail record.
pub fn delivered_mail(text: &str) -> (Option<&str>, &str) {
    fn numbered(header: &str) -> bool {
        header
            .strip_prefix("[#")
            .and_then(|head| head.strip_suffix(']'))
            .and_then(|head| head.split_once(' '))
            .is_some_and(|(id, _)| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    }
    let Some((head, body)) = text.split_once('\n') else {
        return (None, text);
    };
    // Copies from before chat say `Mail from` and `· mail #`.
    if let Some((where_, sender)) = head
        .split_once(" Message from ")
        .or_else(|| head.split_once(" Mail from "))
        && numbered(where_)
        && let Some(sender) = sender.strip_suffix(':')
    {
        return (
            Some(if sender == "the user" { "you" } else { sender }),
            body,
        );
    }
    if let Some(sender) = head
        .strip_prefix("[message from ")
        .and_then(|head| head.strip_suffix(']'))
        && let Some((body, where_)) = body.rsplit_once("\n\n")
        && let Some((where_, id)) = where_
            .split_once(" · message #")
            .or_else(|| where_.split_once(" · mail #"))
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && numbered(where_)
    {
        return (Some(sender), body);
    }
    (None, text)
}

pub fn chat_preview(source: &str) -> Option<String> {
    // Preview a literal, not an interpretation of Python.
    let source = source.trim_start();
    if let Some(args) = source.strip_prefix("chat.send(") {
        return literal_argument(args.trim_start());
    }
    let args = source.strip_prefix("mail.send(")?.trim_start();
    let body = args
        .strip_prefix("\"user\"")
        .or_else(|| args.strip_prefix("'user'"))?
        .trim_start()
        .strip_prefix(',')?
        .trim_start();
    literal_argument(body)
}

pub fn literal_argument(body: &str) -> Option<String> {
    let quote = body.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let end = body[1..]
        .char_indices()
        .scan(false, |escape, (at, c)| {
            let terminator = !*escape && c == quote;
            *escape = !*escape && c == '\\';
            Some(terminator.then_some(at + 2))
        })
        .flatten()
        .next()?;
    if !body[end..].trim_start().starts_with([',', ')']) {
        return None;
    }
    let literal = &body[..end];
    if quote == '"' {
        serde_json::from_str::<String>(literal).ok()
    } else {
        Some(
            literal[1..literal.len() - 1]
                .replace("\\'", "'")
                .replace("\\n", "\n"),
        )
    }
}

pub fn python_shell_command(source: &str) -> Option<String> {
    let source = source.trim_start();
    let args = source
        .strip_prefix("await command(")
        .or_else(|| source.strip_prefix("command("))?;
    literal_argument(args.trim_start())
}

pub fn status_preview(source: &str) -> Option<String> {
    let args = source.trim_start().strip_prefix("mail.status(")?;
    let (thread, text) = args.split_once(',')?;
    // If it is an expression rather than a bare id, the first comma may
    // belong to that expression. Use the general caption in that case.
    if !thread
        .trim()
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"#_'\"".contains(&c))
    {
        return None;
    }
    literal_argument(text.trim_start())
}

// The two APIs share transcript vocabulary, including in old recordings.
pub fn chat_call(source: &str) -> Option<&str> {
    let source = source.trim_start();
    source
        .strip_prefix("chat.")
        .or_else(|| source.strip_prefix("mail."))
        .and_then(|call| call.split_once('('))
        .map(|(name, _)| name)
}

pub fn chat_operation(source: &str) -> Option<&'static str> {
    Some(match chat_call(source)? {
        "status" => "set thread status",
        "send" => "send a message",
        "edit" => "edit a message",
        "delete" => "delete a message",
        "read" => "read messages",
        "roots" => "list projects",
        "search" => "search messages",
        "fork" => "start a tangent",
        "start" => "start a thread",
        "join" => "follow a thread",
        "leave" => "leave a thread",
        "name" => "name a thread",
        "move" => "move a message",
        _ => return None,
    })
}

pub fn tool_heading(tool: &UiTool, source: &str) -> String {
    let native = matches!(tool.name.as_str(), "exec" | "mcp__py__exec");
    if native && let Some(mail) = chat_preview(source) {
        let verb = match tool.status {
            UiToolStatus::Error | UiToolStatus::Cancelled => Some("tried to write to you"),
            UiToolStatus::Running => Some("writing to you"),
            _ => None, // Only the chat log says what was actually written.
        };
        if let Some(verb) = verb {
            return format!("{verb}: {}", preview(&mail));
        }
    }
    if native && let Some(status) = status_preview(source) {
        return if status.is_empty() {
            "cleared the status".to_owned()
        } else {
            format!("set status \"{}\"", preview(&status))
        };
    }
    if native && let Some(action) = chat_operation(source) {
        return action.to_owned();
    }
    if native && let Some(shell) = python_shell_command(source) {
        return format!("$ {shell}");
    }
    if native && source.trim() == "end_turn()" {
        return "ended the turn".into();
    }
    if native {
        return format!("ran code: {}", source.trim_end());
    }
    source.trim_end().to_owned()
}

pub fn preview(text: &str) -> String {
    let mut lines = text.trim().lines();
    let line = lines.next().unwrap_or_default();
    let mut result = line.chars().take(100).collect::<String>();
    if result.len() < line.len() || lines.next().is_some() {
        result.push('…');
    }
    result
}

pub fn tool_detail(tool: &UiTool, source: &str) -> Option<String> {
    tool_detail_part(tool, source, 0..tool_output(tool).map_or(0, str::len))
}

/// What a call printed, or the error it ended with, as [`tool_detail`]
/// shows it.
pub fn tool_output(tool: &UiTool) -> Option<&str> {
    tool.output
        .as_deref()
        .or(tool.error.as_deref())
        .map(str::trim_end)
}

/// [`tool_detail`] of the part of [`tool_output`] in `range` alone, which
/// a long output is shown in: the first part has what comes before the
/// output too.
pub fn tool_detail_part(tool: &UiTool, source: &str, range: Range<usize>) -> Option<String> {
    let first = range.start == 0;
    let mut detail = Vec::new();
    if first
        && matches!(tool.name.as_str(), "exec" | "mcp__py__exec")
        && let Some(mail) = chat_preview(source)
        && preview(&mail) != mail
    {
        detail.push(mail);
    }
    if let Some(output) = tool_output(tool) {
        let output = &output[range];
        detail.push(if chat_operation(source).is_some() {
            output
                .lines()
                .map(|line| chat_output_line(source, line))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            output.to_owned()
        });
    } else if first && tool.status == UiToolStatus::Error {
        detail.push("the host recorded no output".into());
    }
    (!detail.is_empty()).then(|| indented(&detail.join("\n")))
}

/// Each line of `text` two spaces in.
fn indented(text: &str) -> String {
    let mut out =
        String::with_capacity(text.len() + 2 * text.bytes().filter(|&b| b == b'\n').count() + 2);
    for (at, line) in text.lines().enumerate() {
        if at != 0 {
            out.push('\n');
        }
        out.push_str("  ");
        out.push_str(line);
    }
    out
}

fn number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn unnumber(text: &str) -> Option<&str> {
    let (key, text) = text.strip_prefix('#')?.split_once(' ')?;
    number(key).then_some(text)
}

/// A few mail tools print a listing by putting numbers in front of each
/// result. Keep the subject, writer, and excerpt instead of that notation.
fn chat_output_line(source: &str, line: &str) -> String {
    let call = chat_call(source);
    if call == Some("search")
        && let Some((subject, result)) = unnumber(line).and_then(|line| {
            line.split_once(" · message #")
                .or_else(|| line.split_once(" · mail #"))
        })
        && let Some((id, excerpt)) = result.split_once(" · ")
        && number(id)
    {
        return format!("{subject} · {excerpt}");
    }
    if call == Some("roots") {
        return unnumber(line).unwrap_or(line).to_owned();
    }
    if call == Some("read") {
        if let Some(subject) = line
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .and_then(unnumber)
        {
            return subject.to_owned();
        }
        let line_without_arrow = line.strip_prefix("→ ").unwrap_or(line);
        if let Some((writer, body)) =
            unnumber(line_without_arrow).and_then(|line| line.split_once(": "))
        {
            let (label, marks) = read_writer(writer);
            if label == "user"
                || label == "system"
                || label.starts_with("eng-")
                || label.starts_with("adv-")
            {
                let mut writer = if label == "user" { "you" } else { label }.to_owned();
                for mark in marks {
                    writer.push_str(&format!(" ({mark})"));
                }
                let marker = if line_without_arrow == line {
                    ""
                } else {
                    "→ "
                };
                return format!("{marker}{writer}: {body}");
            }
        }
    }
    chat_receipt(line).to_owned()
}

/// Split the marks `chat.read` puts after a writer's label: `(edited)`,
/// `(flash)`, `(to eng-x)`, and `(retry of #3)` or the older
/// `(reply to #3)`. Returns the label and the marks a reader needs, which
/// leave out the machine id of a retry.
fn read_writer(writer: &str) -> (&str, Vec<&str>) {
    let mut label = writer;
    let mut marks = Vec::new();
    while let Some((rest, mark)) = label
        .strip_suffix(')')
        .and_then(|label| label.rsplit_once(" ("))
    {
        if mark == "edited"
            || mark == "flash"
            || mark.strip_prefix("to ").is_some_and(|to| !to.is_empty())
        {
            marks.push(mark);
        } else if !mark
            .strip_prefix("retry of #")
            .or_else(|| mark.strip_prefix("reply to #"))
            .is_some_and(number)
        {
            break;
        }
        label = rest;
    }
    marks.reverse();
    (label, marks)
}

// These fixed receipts are useful to the model with their machine ids,
// but in the transcript the writing step already points to the actual mail.
fn chat_receipt(line: &str) -> &str {
    for (prefix, words) in [
        ("Sent mail #", "Sent a message."),
        ("Started #", "Started the thread."),
        ("Joined #", "Followed the thread."),
        ("Left #", "Left the thread."),
        ("Named #", "Named the thread."),
    ] {
        if let Some(number) = line
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix('.'))
            && self::number(number)
        {
            return words;
        }
    }
    if let Some((message, thread)) = line
        .strip_prefix("Moved #")
        .and_then(|rest| rest.strip_suffix('.'))
        .and_then(|rest| rest.split_once(" to #"))
        && number(message)
        && number(thread)
    {
        return "Moved the message.";
    }
    if let Some((number, advice)) = line
        .strip_prefix("Mail #")
        .and_then(|rest| rest.split_once(" has no user reply. If it is still live, "))
        && self::number(number)
    {
        if advice == "ask its writer to use `mail.edit` for updates." {
            return "The earlier message is unanswered. If it is still live, ask its writer to update it.";
        }
        if advice
            .strip_prefix("use `mail.edit(")
            .and_then(|rest| rest.strip_suffix(", ...)` for updates."))
            == Some(number)
        {
            return "The earlier message is unanswered. If it is still live, update it instead.";
        }
    }
    line
}

pub fn tool_status_label(status: UiToolStatus) -> &'static str {
    match status {
        UiToolStatus::Running => "…",
        UiToolStatus::Success => "ok",
        UiToolStatus::Reported => "reported",
        UiToolStatus::Error => "error",
        UiToolStatus::Cancelled => "cancelled",
        UiToolStatus::Ended => "ended",
    }
}

/// How long a call ran, or has run while it still runs: a running one
/// counts only once it reaches a second, a finished one says even a moment.
pub fn tool_duration_at(tool: &UiTool, now_ms: u64) -> Option<Duration> {
    let started_at = tool.started_at?.0;
    match tool.finished_at {
        Some(finished_at) => Some(Duration::from_millis(
            finished_at.0.saturating_sub(started_at),
        )),
        None => {
            let duration = Duration::from_millis(now_ms.saturating_sub(started_at));
            (tool.status == UiToolStatus::Running && Duration::from_secs(1) <= duration)
                .then_some(duration)
        }
    }
}

pub fn format_tool_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    if seconds == 0 {
        format!("{}ms", duration.as_millis())
    } else if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m{}s", seconds / 60, seconds % 60)
    }
}

pub fn format_running_duration(started_at_ms: u64, now_ms: u64) -> String {
    let duration = Duration::from_millis(now_ms.saturating_sub(started_at_ms));
    if duration < Duration::from_secs(1) {
        String::new()
    } else {
        format!(" {}", format_tool_duration(duration))
    }
}

/// Label for a tool call, with the kind of verb it is.
///
/// Shell-like tools (Codex `shell`/`shell_command`, Claude `Bash`) render as
/// `$ command`. Code-mode cells (the native `exec` tool and Claude Code's
/// `mcp__py__exec`) render as the source itself, with no tool name in front:
/// the code is what the reader came for, and "exec" says nothing it does not.
/// Claude's file tools render as `read/write/edit path` so the transcript
/// shows the touched file instead of raw JSON arguments. Argument extraction
/// tolerates the partial JSON seen while arguments stream.
pub fn tool_label(name: &str, arguments: &str, format: ArgumentsFormat) -> (String, ToolVerb) {
    match name {
        "shell" | "shell_command" | "Bash" => {
            let command = shell_command_argument_label(arguments, format);
            let label = if command.is_empty() {
                "$".to_owned()
            } else {
                format!("$ {command}")
            };
            (label, ToolVerb::Shell)
        }
        "exec" | "mcp__py__exec" => (exec_source_label(arguments, format), ToolVerb::Shell),
        "Read" | "Write" | "Edit" => {
            let verb = name.to_ascii_lowercase();
            let label = match json_text_field(arguments, "file_path", format) {
                Some(path) if !path.is_empty() => format!("{verb} {path}"),
                _ => verb,
            };
            (label, ToolVerb::Name)
        }
        _ if arguments.is_empty() => (name.to_owned(), ToolVerb::Name),
        _ => (format!("{name} {arguments}"), ToolVerb::Name),
    }
}

/// The source of a code-mode cell. The native `exec` tool sends the source
/// as its whole argument string; Claude Code's `mcp__py__exec` wraps it as
/// `{"source": ...}`. Trailing blank lines are dropped so the status marker
/// lands after the last line of code rather than on a line of its own.
pub fn exec_source_label(arguments: &str, format: ArgumentsFormat) -> String {
    let source = match format {
        ArgumentsFormat::Text => arguments.to_owned(),
        ArgumentsFormat::Json => json_text_field(arguments, "source", format).unwrap_or_default(),
    };
    source.trim_end().to_owned()
}

pub fn shell_command_argument_label(arguments: &str, format: ArgumentsFormat) -> String {
    match format {
        ArgumentsFormat::Text => arguments.to_owned(),
        ArgumentsFormat::Json => json_text_field(arguments, "command", format).unwrap_or_default(),
    }
}

pub fn json_text_field(arguments: &str, key: &str, format: ArgumentsFormat) -> Option<String> {
    // Text arguments are what the model wrote, not an object with fields in
    // it. Parsing them would be wrong as well as wasted.
    if format == ArgumentsFormat::Text || !arguments.trim_start().starts_with('{') {
        return None;
    }

    // Completed historical calls should be parsed in one pass. The streaming
    // parser repairs its partial result after every character, which is useful
    // for live arguments but quadratic for a large completed command.
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) {
        return value.get(key)?.as_str().map(str::to_owned);
    }

    let mut parser = json_stream::JsonStreamParser::new();
    for character in arguments.chars() {
        if parser.add_char(character).is_err() {
            return None;
        }
    }
    parser
        .get_result()
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::to_owned)
}

/// Every step that went wrong among `blocks`: its block, how many times
/// in a row it was said, and when, where it says.
pub fn error_blocks(
    blocks: &[std::sync::Arc<UiBlock>],
) -> impl DoubleEndedIterator<Item = (usize, u32, Option<u64>)> + '_ {
    blocks.iter().enumerate().filter_map(|(block, value)| {
        let (times, at) = match &**value {
            UiBlock::Failure { times, at, .. } => (*times, Some(at.0)),
            UiBlock::Tool(tool) if tool.status == UiToolStatus::Error => {
                (1, tool.finished_at.or(tool.started_at).map(|at| at.0))
            }
            _ => return None,
        };
        Some((block, times, at))
    })
}

/// The errors since the last step that went right: what a transcript
/// says it is stuck on.
pub fn current_errors(blocks: &[std::sync::Arc<UiBlock>]) -> u32 {
    let last_ok = blocks.iter().rposition(|block| match &**block {
        UiBlock::Responded => true,
        UiBlock::Tool(tool) => tool.status == UiToolStatus::Success,
        _ => false,
    });
    error_blocks(&blocks[last_ok.map_or(0, |block| block + 1)..])
        .map(|(_, times, _)| times)
        .sum()
}

/// The block of the step that wrote `mail`: where its post was recorded,
/// or for a failed stop the error that stopped it. An old transcript
/// without the record lands on the one call that ran while it was sent.
pub fn mail_block(
    blocks: &[std::sync::Arc<UiBlock>],
    mail: &rho_agent_types::Message,
) -> Option<usize> {
    use rho_agent_types::Address;
    let (version, _) = mail.version();
    let written = blocks
        .iter()
        .rposition(|item| {
            matches!(&**item,
                UiBlock::MailWritten { message, version: Some(recorded) }
                    if *message == mail.id && *recorded == version
            )
        })
        .or_else(|| {
            blocks.iter().rposition(|item| {
                matches!(&**item,
                    UiBlock::MailWritten { message, version: None } if *message == mail.id
                )
            })
        });
    if let Address::System { since, stop, .. } = mail.from {
        if stop == rho_agent_types::Stop::Failed {
            // A stop is posted after the runtime writes why it stopped.
            let error = error_blocks(blocks).rev().find(|(block, _, at)| {
                written.is_none_or(|written| *block < written)
                    && at.is_some_and(|at| at >= since.0 && at <= mail.at.0)
            });
            if let Some((block, _, _)) = error {
                return Some(block);
            }
        }
        return written;
    }
    if written.is_some() {
        return written;
    }

    if mail.revision != rho_agent_types::Revision::Original {
        return None;
    }
    // Older transcripts lack the send event. Jump only when the recorded
    // cell overlaps the send, not merely to the latest unrelated command.
    let mut overlapping = blocks.iter().enumerate().filter_map(|(block, item)| {
        let UiBlock::Tool(tool) = &**item else {
            return None;
        };
        let start = tool.started_at?;
        let end = tool.finished_at?;
        (start <= mail.at && mail.at <= end).then_some(block)
    });
    let only = overlapping.next()?;
    overlapping.next().is_none().then_some(only)
}

#[cfg(test)]
mod tests {
    use rho_agent_types::UnixMs;

    use super::*;

    fn tool(status: UiToolStatus) -> UiTool {
        UiTool {
            timing: Default::default(),
            id: "tool-1".to_owned(),
            name: "shell_command".to_owned(),
            arguments: "echo ok".to_owned(),
            format: ArgumentsFormat::Text,
            preview: None,
            status,
            output: None,
            error: None,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn a_shell_call_labels_with_its_command() {
        let (label, _) = tool_label(
            "shell_command",
            r#"{"command":"cargo build"}"#,
            ArgumentsFormat::Json,
        );
        assert_eq!(label, "$ cargo build");
    }

    #[test]
    fn shell_command_argument_label_extracts_streaming_json() {
        let json = ArgumentsFormat::Json;
        assert_eq!(
            shell_command_argument_label(r#"{"command":"echo"#, json),
            "echo"
        );
        assert_eq!(shell_command_argument_label(r#"{"comm"#, json), "");
        // Raw text is what `Text` is for; a `Json` tool with no object in it
        // has no command to show.
        assert_eq!(shell_command_argument_label("echo ok", json), "");
        assert_eq!(
            shell_command_argument_label("echo ok", ArgumentsFormat::Text),
            "echo ok"
        );
    }

    #[test]
    fn a_text_tool_is_never_parsed_as_json() {
        let source = "{\"source\": 1}\nprint(2)\n";
        assert_eq!(
            tool_label("exec", source, ArgumentsFormat::Text),
            ("{\"source\": 1}\nprint(2)".to_owned(), ToolVerb::Shell)
        );
        assert_eq!(
            shell_command_argument_label("{ echo ok; }", ArgumentsFormat::Text),
            "{ echo ok; }"
        );
    }

    #[test]
    fn claude_bash_renders_as_shell_prompt() {
        assert_eq!(
            tool_label(
                "Bash",
                r#"{"command":"cargo test","description":"Run tests"}"#,
                ArgumentsFormat::Json,
            ),
            ("$ cargo test".to_owned(), ToolVerb::Shell)
        );
        // Streaming partial JSON still resolves the command field.
        assert_eq!(
            tool_label("Bash", r#"{"command":"cargo te"#, ArgumentsFormat::Json),
            ("$ cargo te".to_owned(), ToolVerb::Shell)
        );
        assert_eq!(
            tool_label("Bash", r#"{"desc"#, ArgumentsFormat::Json),
            ("$".to_owned(), ToolVerb::Shell)
        );
    }

    #[test]
    fn native_exec_renders_its_source_without_the_tool_name() {
        let code = "x = 1\nprint(x)\n";
        assert_eq!(
            tool_label("exec", code, ArgumentsFormat::Text),
            ("x = 1\nprint(x)".to_owned(), ToolVerb::Shell)
        );
        assert_eq!(
            tool_label("exec", "", ArgumentsFormat::Text),
            (String::new(), ToolVerb::Shell)
        );
    }

    #[test]
    fn claude_code_py_exec_renders_its_source_without_the_tool_name() {
        assert_eq!(
            tool_label(
                "mcp__py__exec",
                r#"{"source":"print(1)\n"}"#,
                ArgumentsFormat::Json
            ),
            ("print(1)".to_owned(), ToolVerb::Shell)
        );
        // Streaming partial JSON still resolves the source field.
        assert_eq!(
            tool_label("mcp__py__exec", r#"{"source":"comm"#, ArgumentsFormat::Json),
            ("comm".to_owned(), ToolVerb::Shell)
        );
        assert_eq!(
            tool_label("mcp__py__exec", r#"{"sou"#, ArgumentsFormat::Json),
            (String::new(), ToolVerb::Shell)
        );
    }

    #[test]
    fn claude_file_tools_render_verb_and_path() {
        assert_eq!(
            tool_label(
                "Read",
                r#"{"file_path":"/tmp/a.rs","limit":40}"#,
                ArgumentsFormat::Json
            ),
            ("read /tmp/a.rs".to_owned(), ToolVerb::Name)
        );
        assert_eq!(
            tool_label(
                "Edit",
                r#"{"file_path":"/tmp/a.rs","old_string":"a","new_string":"b"}"#,
                ArgumentsFormat::Json,
            ),
            ("edit /tmp/a.rs".to_owned(), ToolVerb::Name)
        );
        assert_eq!(
            tool_label("Write", r#"{"file_p"#, ArgumentsFormat::Json),
            ("write".to_owned(), ToolVerb::Name)
        );
    }

    #[test]
    fn chat_receipts_leave_out_machine_keys_and_keep_other_output() {
        let mut exec = tool(UiToolStatus::Success);
        exec.name = "exec".into();
        exec.format = ArgumentsFormat::Text;
        exec.arguments = "mail.status(273, 'waiting')\nmail.send('user', reply)".into();
        exec.output = Some(concat!(
            "Sent mail #897.\n",
            "Mail #273 has no user reply. If it is still live, use `mail.edit(273, ...)` for updates.\n",
            "Check #273 in my tests."
        ).into());
        let source = exec.arguments.as_str();
        assert_eq!(
            tool_detail(&exec, source).as_deref(),
            Some(concat!(
                "  Sent a message.\n",
                "  The earlier message is unanswered. If it is still live, update it instead.\n",
                "  Check #273 in my tests."
            ))
        );
        assert_eq!(
            chat_receipt(
                "Mail #16 has no user reply. If it is still live, ask its writer to use `mail.edit` for updates."
            ),
            "The earlier message is unanswered. If it is still live, ask its writer to update it."
        );
        assert_eq!(chat_receipt("Moved #976 to #2."), "Moved the message.");
        assert_eq!(chat_receipt("Sent mail #unknown."), "Sent mail #unknown.");
    }

    #[test]
    fn structured_chat_search_keeps_subjects_and_excerpts_not_tool_keys() {
        for api in ["chat", "mail"] {
            assert_eq!(
                chat_output_line(
                    &format!("{api}.search('race')"),
                    "#14 Race on clock · mail #77 · Check #31 in the fixture"
                ),
                "Race on clock · Check #31 in the fixture"
            );
            assert_eq!(
                chat_output_line(
                    &format!("{api}.read(14)"),
                    "→ #77 user (reply to #97): Keep #31 in the test"
                ),
                "→ you: Keep #31 in the test"
            );
            assert_eq!(
                chat_output_line(&format!("{api}.read(14)"), "#31 in the human continuation"),
                "#31 in the human continuation"
            );
        }
        assert_eq!(
            chat_output_line(
                "chat.search('race')",
                "#14 Race on clock · message #77 · Check #31 in the fixture"
            ),
            "Race on clock · Check #31 in the fixture"
        );
        for (line, shown) in [
            (
                "#78 user (edited) (retry of #77): Keep the clock",
                "you (edited): Keep the clock",
            ),
            (
                "→ #79 eng-ab (flash): Trying a seed",
                "→ eng-ab (flash): Trying a seed",
            ),
            (
                "#80 adv-cd (edited) (to eng-ab): Look at the boundary",
                "adv-cd (edited) (to eng-ab): Look at the boundary",
            ),
            // An unknown mark leaves the line as the tool printed it.
            ("#81 user (draft): Hi", "#81 user (draft): Hi"),
        ] {
            assert_eq!(chat_output_line("chat.read(14)", line), shown);
        }
    }

    fn exec(source: &str, status: UiToolStatus) -> UiTool {
        let mut exec = tool(status);
        exec.name = "exec".into();
        exec.arguments = source.into();
        exec
    }

    /// A message the agent is writing reads as its words, not as the call
    /// that sends it; a send whose words are not literal says only that.
    #[test]
    fn a_send_reads_as_the_words_it_sends() {
        let running = exec("", UiToolStatus::Running);
        assert_eq!(
            tool_heading(&running, "mail.send('user', 'Hello', thread=2, ping=False)"),
            "writing to you: Hello"
        );
        assert_eq!(
            tool_heading(
                &running,
                r#"chat.send("Checking the clock.", "flash", thread=2)"#
            ),
            "writing to you: Checking the clock."
        );
        assert_eq!(
            tool_heading(&running, "chat.send(result, kind, thread=2)"),
            "send a message"
        );
        assert_eq!(
            tool_heading(&running, "mail.send(agent, text, thread=2)"),
            "send a message"
        );
    }

    /// Handed-over mail loses the model's envelope, never the user's words.
    #[test]
    fn delivered_mail_keeps_the_words_and_finds_who_sent_them() {
        for footer in ["message", "mail"] {
            assert_eq!(
                delivered_mail(&format!(
                    "[message from eng-source]\nTiming note\n\n[#31 tide › Slow clock] · {footer} #46"
                )),
                (Some("eng-source"), "Timing note")
            );
        }
        assert_eq!(
            delivered_mail("[#219 tide › Clock] Message from eng-ab:\nDone."),
            (Some("eng-ab"), "Done.")
        );
        assert_eq!(
            delivered_mail("[#219 tide › Clock] Message from the user:\nGo."),
            (Some("you"), "Go.")
        );
        assert_eq!(
            delivered_mail(
                "[#219 tide › Check the delayed timer] Mail from the user:\nSearch #31 in my tests."
            ),
            (Some("you"), "Search #31 in my tests.")
        );
        assert_eq!(
            delivered_mail("[#12] is my code's literal\nkeep it"),
            (None, "[#12] is my code's literal\nkeep it")
        );
    }

    #[test]
    fn long_shell_and_code_inputs_keep_their_last_token_and_lines() {
        let done = exec("", UiToolStatus::Success);
        let shell = format!("printf '%s' {}", "x".repeat(150));
        let source = format!("command({shell:?})");
        assert_eq!(tool_heading(&done, &source), format!("$ {shell}"));
        assert!(tool_detail(&done, &source).is_none());

        let source = format!("{}\nsecond_call()", "long_call(".repeat(12));
        assert_eq!(tool_heading(&done, &source), format!("ran code: {source}"));
    }

    #[test]
    fn a_status_step_describes_the_action_without_printing_machine_arguments() {
        let done = exec("", UiToolStatus::Success);
        assert_eq!(
            tool_heading(
                &done,
                "mail.status(273, 'Waiting for clarification')\nend_turn()"
            ),
            "set status \"Waiting for clarification\""
        );
        assert_eq!(
            tool_heading(
                &done,
                "mail.status(pick_thread(a, b), pending_status)\nend_turn()"
            ),
            "set thread status"
        );
    }

    /// A streak of retries reads once, naming the runtime, counted, from
    /// when the streak began.
    #[test]
    fn retry_noise_uses_the_runtime_and_the_start_of_the_streak() {
        let retrying = FailureKind::Retrying {
            runtime: Some("sol-low".into()),
        };
        assert_eq!(
            failure_summary(
                &retrying,
                "connecting to the Responses endpoint: IO error: Connection refused (os error 111)",
                12,
                "09:12"
            ),
            "can't reach its model sol-low · retrying ×12 · since 09:12"
        );
        assert_eq!(
            failure_summary(
                &FailureKind::Retrying { runtime: None },
                "overloaded",
                1,
                "09:12"
            ),
            "its model did not answer · retrying · since 09:12"
        );
    }

    #[test]
    fn a_literal_notebook_shell_command_reads_as_a_shell_prompt() {
        let mut done = exec(
            r#"await command("printf '%s' \"the clock\"")"#,
            UiToolStatus::Success,
        );
        done.output = Some("the clock".into());
        let (source, verb) = tool_label(&done.name, &done.arguments, done.format);
        assert_eq!(verb, ToolVerb::Shell);
        assert_eq!(tool_heading(&done, &source), "$ printf '%s' \"the clock\"");
        assert_eq!(tool_detail(&done, &source).as_deref(), Some("  the clock"));
        assert_eq!(
            python_shell_command("await command('test ' + filename)"),
            None
        );
    }

    /// A failed call keeps its output under it, and one that left none says
    /// so; a report is no success and has no duration.
    #[test]
    fn a_failed_call_keeps_its_output_and_a_report_has_no_duration() {
        let mut failed = tool(UiToolStatus::Error);
        failed.output = Some("500 samples\nFAIL: clock jumped backward\n".to_owned());
        assert_eq!(
            tool_detail(&failed, "echo ok").as_deref(),
            Some("  500 samples\n  FAIL: clock jumped backward")
        );
        let mut silent = tool(UiToolStatus::Error);
        silent.started_at = Some(UnixMs(1_000));
        silent.finished_at = Some(UnixMs(1_240));
        assert_eq!(
            tool_detail(&silent, "echo ok").as_deref(),
            Some("  the host recorded no output")
        );
        assert_eq!(
            tool_duration_at(&silent, 10_000).map(format_tool_duration),
            Some("240ms".to_owned())
        );

        let mut reported = tool(UiToolStatus::Reported);
        reported.started_at = Some(UnixMs(1_000));
        assert_eq!(tool_status_label(UiToolStatus::Reported), "reported");
        assert_eq!(tool_duration_at(&reported, 10_000), None);
    }

    #[test]
    fn a_running_call_counts_from_a_second() {
        let mut running = tool(UiToolStatus::Running);
        running.started_at = Some(UnixMs(1_000));
        assert_eq!(tool_duration_at(&running, 1_999), None);
        assert_eq!(
            tool_duration_at(&running, 2_000),
            Some(Duration::from_secs(1))
        );
        let mut done = tool(UiToolStatus::Success);
        done.started_at = Some(UnixMs(1_000));
        done.finished_at = Some(UnixMs(3_500));
        assert_eq!(
            tool_duration_at(&done, 10_000).map(format_tool_duration),
            Some("2s".to_owned())
        );
    }

    /// Only errors since the last step that went right count, but every
    /// error is still there to move to.
    #[test]
    fn only_errors_after_recovery_count_but_older_errors_are_navigable() {
        use std::sync::Arc;
        let failed = |times| {
            Arc::new(UiBlock::Failure {
                kind: FailureKind::Retrying { runtime: None },
                since: UnixMs(4),
                at: UnixMs(18),
                text: "connecting to the model".into(),
                times,
            })
        };
        let mut blocks = vec![
            failed(12),
            Arc::new(UiBlock::AssistantMessage {
                text: "partial reply".into(),
                phase: None,
            }),
        ];
        assert_eq!(current_errors(&blocks), 12);
        blocks.push(Arc::new(UiBlock::Responded));
        assert_eq!(current_errors(&blocks), 0);
        blocks.push(failed(2));
        assert_eq!(current_errors(&blocks), 2);
        assert_eq!(
            error_blocks(&blocks)
                .map(|(_, times, _)| times)
                .collect::<Vec<_>>(),
            [12, 2]
        );
    }

    #[test]
    fn mail_lands_on_the_latest_write_or_the_failure_of_its_own_run() {
        use std::sync::Arc;

        use rho_agent_types::{
            Address, AgentId, ChatSeq, Message, MessageId, Revision, Stop, Voice,
        };

        let agent = AgentId::from_counter(15, &rho_agent_types::AgentIdDomain(0)).unwrap();
        let id = MessageId(ChatSeq(19));
        let mut mail = Message {
            id,
            at: UnixMs(32),
            parent: None,
            retry_of: None,
            thread_reply: None,
            voice: Voice::Message,
            from: Address::Agent(agent),
            content: Vec::new(),
            revision: Revision::Edited {
                seq: ChatSeq(2),
                at: UnixMs(2),
            },
        };
        let mark = |message| {
            Arc::new(UiBlock::MailWritten {
                message,
                version: None,
            })
        };
        let failure = |at| {
            Arc::new(UiBlock::Failure {
                kind: FailureKind::Stopped,
                since: UnixMs(at),
                text: "fixture failure".into(),
                times: 1,
                at: UnixMs(at),
            })
        };
        let blocks = [
            mark(id),
            failure(12), // Before this run.
            failure(24),
            mark(id),    // The edit, or the system stop when framed as that mail.
            failure(32), // Same millisecond but after the host posted.
            mark(MessageId(ChatSeq(103))), // Mail in a later step.
        ];
        assert_eq!(mail_block(&blocks, &mail), Some(3));
        mail.from = Address::System {
            agent,
            since: UnixMs(20),
            stop: Stop::Failed,
        };
        assert_eq!(mail_block(&blocks, &mail), Some(2));
        mail.from = Address::System {
            agent,
            since: UnixMs(25),
            stop: Stop::Failed,
        };
        assert_eq!(mail_block(&blocks, &mail), Some(3));
    }
}

//! Typed Claude Code protocol support for Rho.
//!
//! This crate deliberately stays at the Claude Code boundary: process
//! spawning, stream-json messages, and transcript loading. Rho-specific
//! projection into `rho_agent_types::transcript` lives in `rho-agent`.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use camino::Utf8PathBuf;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub mod accounts;
pub mod mcp;
pub mod namespace;
pub mod plugin;
pub mod protocol;
mod session_files;
pub mod settings;
mod transcript;

pub use protocol::{ClaudeEvent, Effort, Model, Session};
pub use session_files::delete_session_files;
pub use transcript::*;

const DEFAULT_COMMAND: &str = "claude";
#[allow(dead_code)]
const CLAUDE_AGENT_SDK_VERSION: &str = "0.3.201";
const CLAUDE_CODE_AUTO_COMPACT_WINDOW: &str = "390000";
/// Above this Claude Code saves a tool result to a file for its own read
/// tools, which Rho disables; the notebook's budgets bound results instead.
const MAX_MCP_OUTPUT_TOKENS: &str = "1000000";
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const KILL_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

/// The `--permission-mode` Rho runs Claude Code in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionMode {
    /// Every call runs.
    Bypass,
    /// The auto mode classifier approves each call.
    Auto,
}

#[derive(Clone, Debug)]
pub struct ClaudeCodeOptions {
    pub command: Utf8PathBuf,
    pub cwd: Utf8PathBuf,
    pub model: Model,
    pub effort: Effort,
    pub permission_mode: PermissionMode,
    pub session: Session,
    pub env: Vec<(String, String)>,
    /// A plugin to load for this session only, such as [`plugin`]'s.
    pub plugin_dir: Option<Utf8PathBuf>,
}

impl ClaudeCodeOptions {
    pub fn new(
        cwd: impl Into<Utf8PathBuf>,
        model: Model,
        effort: Effort,
        permission_mode: PermissionMode,
        session_id: uuid::Uuid,
    ) -> Self {
        let cwd = cwd.into();
        Self {
            command: DEFAULT_COMMAND.into(),
            cwd: cwd.clone(),
            model,
            effort,
            permission_mode,
            session: Session::New { session_id },
            env: Vec::new(),
            plugin_dir: None,
        }
    }

    pub fn set_env(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.env.push((name.into(), value.into()));
    }

    fn args(&self) -> Vec<String> {
        let mut args = vec![
            "--output-format".to_owned(),
            "stream-json".to_owned(),
            "--verbose".to_owned(),
            "--input-format".to_owned(),
            "stream-json".to_owned(),
            "--include-partial-messages".to_owned(),
            "--permission-mode".to_owned(),
            match self.permission_mode {
                PermissionMode::Bypass => "bypassPermissions",
                PermissionMode::Auto => "auto",
            }
            .to_owned(),
        ];
        if self.permission_mode == PermissionMode::Bypass {
            args.push("--allow-dangerously-skip-permissions".to_owned());
        }
        args.extend([
            "--model".to_owned(),
            self.model.as_arg().to_owned(),
            "--effort".to_owned(),
            self.effort.as_arg().to_owned(),
            // Render the system prompt on every request rather than once per
            // conversation, so a prompt edit reaches agents that already exist.
            "--system-prompt-snapshot".to_owned(),
            "off".to_owned(),
        ]);
        if let Some(dir) = &self.plugin_dir {
            args.push("--plugin-dir".to_owned());
            args.push(dir.to_string());
        }
        match &self.session {
            Session::New { session_id } => {
                args.push("--session-id".to_owned());
                args.push(session_id.to_string());
            }
            Session::Resume { session_id } => {
                args.push("--resume".to_owned());
                args.push(session_id.to_string());
            }
            Session::Fork {
                session_id,
                source_session_id,
                resume_at,
            } => {
                args.push("--resume".to_owned());
                args.push(source_session_id.to_string());
                args.push("--fork-session".to_owned());
                args.push(format!("--resume-session-at={resume_at}"));
                args.push(format!("--session-id={session_id}"));
            }
        }
        args
    }

    pub async fn spawn(&self) -> Result<ClaudeCode> {
        ClaudeCode::spawn_command(self.command().await?).await
    }

    pub async fn command(&self) -> Result<Command> {
        // In the dev shell of the flake the working directory is in.
        let mut command =
            rho_devshell::command(self.cwd.as_std_path(), self.command.as_std_path()).await;
        command.env("CLAUDE_CODE_ENTRYPOINT", "sdk-ts");
        command.env("CLAUDE_AGENT_SDK_VERSION", CLAUDE_AGENT_SDK_VERSION);
        command.env(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
            CLAUDE_CODE_AUTO_COMPACT_WINDOW,
        );
        command.env("MAX_MCP_OUTPUT_TOKENS", MAX_MCP_OUTPUT_TOKENS);
        command.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
        command.env("CLAUDE_CODE_DISABLE_BUNDLED_SKILLS", "1");
        // Built-in commit and PR workflow instructions are written for git and
        // conflict with Rho's own git guidance; the github-workflow skill
        // owns that territory instead.
        command.env("CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS", "1");
        // Its nudge after quiet turns asks for a status Rho's own prompt
        // already governs, so agents sent one per step.
        command.env("CLAUDE_CODE_SILENT_TURN_REMINDER", "0");
        if mcp::model_tool_name(self.permission_mode) == mcp::TOOL_NAME {
            command.env("CLAUDE_AGENT_SDK_MCP_NO_PREFIX", "1");
        }
        for (name, value) in &self.env {
            command.env(name, value);
        }
        command.args(self.args());
        // The working directory and PATH are the agent namespace's: the
        // caller already runs in the workset namespace, and `cwd` is a
        // path as the agent sees it, which need not exist on the host.
        command.env_remove("NODE_OPTIONS");
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::null());
        command.kill_on_drop(true);
        Ok(command)
    }
}

/// One text answer from `model` on the account at `account_dir`, to
/// `input` under `instructions`, with no tools and no session kept. Claude
/// Code tries a failed request again itself, so a failure here is final.
/// Dropping the future kills the process.
pub async fn text(
    account_dir: &camino::Utf8Path,
    model: Model,
    instructions: &str,
    input: String,
) -> Result<String> {
    let mut command = Command::new(DEFAULT_COMMAND);
    command
        .args([
            "--print",
            "--output-format",
            "json",
            "--no-session-persistence",
        ])
        .args(["--tools", "", "--strict-mcp-config"])
        .args(["--model", model.as_arg(), "--system-prompt", instructions])
        // Outside any project, so no project's CLAUDE.md is read.
        .current_dir(std::env::temp_dir())
        .env("CLAUDE_CONFIG_DIR", account_dir)
        .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
        .env_remove("NODE_OPTIONS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().context("spawn Claude Code")?;
    let mut stdin = child.stdin.take().context("Claude Code stdin")?;
    stdin.write_all(input.as_bytes()).await?;
    drop(stdin);
    let output = child.wait_with_output().await?;
    let result: protocol::ResultMessage = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("Claude Code exited with {} and no result", output.status))?;
    if result.is_error || result.subtype != protocol::ResultSubtype::Success {
        bail!("{}", result.failure_message());
    }
    result.result.context("Claude Code's result has no text")
}

impl ClaudeCode {
    pub async fn spawn_command(mut command: Command) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let parent = rustix::process::getpid();
            unsafe {
                command.pre_exec(move || {
                    rustix::process::set_parent_process_death_signal(Some(
                        rustix::process::Signal::KILL,
                    ))?;
                    if rustix::process::getppid() != Some(parent) {
                        return Err(std::io::Error::other("Claude owner exited during spawn"));
                    }
                    Ok(())
                });
            }
        }
        let mut child = command.spawn().context("spawn Claude Code")?;
        let stdin = child
            .stdin
            .take()
            .context("Claude Code stdin was not piped")?;
        let stdout = child
            .stdout
            .take()
            .context("Claude Code stdout was not piped")?;
        Ok(ClaudeCode {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout).lines(),
        })
    }
}

pub struct ClaudeCode {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Lines<BufReader<ChildStdout>>,
}

impl ClaudeCode {
    pub async fn send_user_message(&mut self, text: impl Into<String>) -> Result<()> {
        self.write_message(&protocol::InputMessage::user(text))
            .await
    }

    pub async fn send_user_content_with_uuid(
        &mut self,
        content: Vec<rho_agent_types::ContentPart>,
        uuid: String,
    ) -> Result<()> {
        use base64::Engine as _;
        let content = content
            .into_iter()
            .map(|part| match part {
                rho_agent_types::ContentPart::Text { text } => {
                    protocol::InputContent::Text { text }
                }
                rho_agent_types::ContentPart::Image {
                    media_type, data, ..
                } => protocol::InputContent::image(
                    media_type,
                    base64::engine::general_purpose::STANDARD.encode(data),
                ),
            })
            .collect();
        self.write_message(&protocol::InputMessage::user_content_with_uuid(
            content, uuid,
        ))
        .await
    }

    pub async fn interrupt(&mut self) -> Result<String> {
        self.write_control_request(serde_json::json!({"subtype": "interrupt"}))
            .await
    }

    /// Registers in-process MCP servers: from here on the CLI routes their
    /// JSON-RPC traffic to us as `control_request` messages of subtype
    /// `mcp_message`, each answered with [`ClaudeCode::respond_control`].
    /// Returns the request id of the `initialize` control request.
    pub async fn initialize_sdk_mcp(&mut self, servers: &[SdkMcpServer]) -> Result<String> {
        self.write_control_request(sdk_mcp_initialize_request(servers))
            .await
    }

    /// Answers a `control_request` from the CLI successfully.
    pub async fn respond_control(
        &mut self,
        request_id: &str,
        response: serde_json::Value,
    ) -> Result<()> {
        self.write_json(&serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": response,
            },
        }))
        .await
    }

    /// Answers a `control_request` from the CLI with an error.
    pub async fn respond_control_error(&mut self, request_id: &str, error: &str) -> Result<()> {
        self.write_json(&serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "error",
                "request_id": request_id,
                "error": error,
            },
        }))
        .await
    }

    async fn write_control_request(&mut self, request: serde_json::Value) -> Result<String> {
        let request_id = uuid::Uuid::new_v4().to_string();
        self.write_json(&serde_json::json!({
            "type": "control_request",
            "request_id": request_id,
            "request": request,
        }))
        .await?;
        Ok(request_id)
    }

    async fn write_message(&mut self, message: &protocol::InputMessage) -> Result<()> {
        self.write_json(message).await
    }

    async fn write_json(&mut self, message: &impl serde::Serialize) -> Result<()> {
        let Some(stdin) = &mut self.stdin else {
            bail!("Claude Code stdin is closed");
        };
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        stdin.write_all(&bytes).await?;
        stdin.flush().await?;
        Ok(())
    }

    pub async fn next_event(&mut self) -> Result<Option<ClaudeEvent>> {
        loop {
            let Some(line) = self.stdout.next_line().await? else {
                return Ok(None);
            };
            if line.trim().is_empty() {
                continue;
            }
            let message = serde_json::from_str(&line)
                .with_context(|| format!("parse Claude Code stdout line: {line}"))?;
            return Ok(Some(message));
        }
    }

    pub async fn end_input(&mut self) -> Result<()> {
        if let Some(mut stdin) = self.stdin.take() {
            stdin.shutdown().await?;
        }
        Ok(())
    }

    pub async fn close(mut self) -> Result<()> {
        // Ignore write-side errors: the child may already have exited, and we
        // still want to reach the wait/kill path below.
        let _ = self.end_input().await;
        if let Ok(status) = tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, self.wait()).await {
            status?;
            return Ok(());
        }

        self.kill().await
    }

    /// Ends the process at once. Use it while an exec call is open: when its
    /// transport closes, the CLI reports the call as interrupted and samples
    /// the model again before it exits. Its session file loses nothing.
    pub async fn kill(mut self) -> Result<()> {
        self.child.start_kill().context("kill Claude Code")?;
        tokio::time::timeout(KILL_EXIT_TIMEOUT, self.wait())
            .await
            .context("Claude Code did not exit after being killed")??;
        Ok(())
    }

    pub async fn wait(&mut self) -> Result<std::process::ExitStatus> {
        self.child.wait().await.context("wait for Claude Code")
    }
}

/// An MCP server the driving process serves itself over the control channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SdkMcpServer {
    pub name: String,
    /// How long the CLI waits for one tool call before failing it. Unset
    /// leaves the CLI's default (or `MCP_TOOL_TIMEOUT`) in force.
    pub timeout: Option<Duration>,
}

fn sdk_mcp_initialize_request(servers: &[SdkMcpServer]) -> serde_json::Value {
    let names = servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>();
    let configs = servers
        .iter()
        .filter_map(|server| {
            let timeout = server.timeout?;
            Some((
                server.name.clone(),
                serde_json::json!({ "timeout": timeout.as_millis() as u64 }),
            ))
        })
        .collect::<serde_json::Map<_, _>>();
    serde_json::json!({
        "subtype": "initialize",
        "sdkMcpServers": names,
        "sdkMcpServerConfigs": configs,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A one-shot answer on a real account, kept nowhere.
    #[tokio::test]
    #[ignore = "manual: needs a Claude login at ~/.claude-accounts/default"]
    async fn live_text_answers_on_an_account() {
        let home = Utf8PathBuf::from(std::env::var("HOME").unwrap());
        let answer = text(
            &home.join(".claude-accounts/default"),
            Model::Haiku,
            "Answer with the one word the user asks for, alone.",
            "Say: lighthouse".into(),
        )
        .await
        .unwrap();
        assert_eq!(
            answer.trim().trim_end_matches('.').to_lowercase(),
            "lighthouse"
        );
    }

    #[test]
    fn initialize_registers_sdk_mcp_servers() {
        let request = sdk_mcp_initialize_request(&[SdkMcpServer {
            name: "py".into(),
            timeout: Some(Duration::from_secs(7200)),
        }]);
        assert_eq!(
            request,
            json!({
                "subtype": "initialize",
                "sdkMcpServers": ["py"],
                "sdkMcpServerConfigs": { "py": { "timeout": 7_200_000 } },
            })
        );
    }

    #[test]
    fn parses_mcp_control_requests() {
        let event: ClaudeEvent = serde_json::from_str(
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"mcp_message","server_name":"py","message":{"jsonrpc":"2.0","id":3,"method":"tools/list"}}}"#,
        )
        .unwrap();
        assert_eq!(
            event,
            ClaudeEvent::ControlRequest(protocol::ControlRequestMessage {
                request_id: "r1".into(),
                request: protocol::ControlRequest::McpMessage {
                    server_name: "py".into(),
                    message: json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
                },
            })
        );
        let event: ClaudeEvent = serde_json::from_str(
            r#"{"type":"control_request","request_id":"r2","request":{"subtype":"hook_callback","x":1}}"#,
        )
        .unwrap();
        assert_eq!(
            event,
            ClaudeEvent::ControlRequest(protocol::ControlRequestMessage {
                request_id: "r2".into(),
                request: protocol::ControlRequest::Other,
            })
        );
    }

    #[test]
    fn builds_stream_json_args() {
        let options = ClaudeCodeOptions::new(
            "/tmp/project",
            Model::Sonnet,
            Effort::Medium,
            PermissionMode::Bypass,
            uuid::uuid!("00000000-0000-4000-8000-000000000000"),
        );

        assert_eq!(
            options.args(),
            [
                "--output-format",
                "stream-json",
                "--verbose",
                "--input-format",
                "stream-json",
                "--include-partial-messages",
                "--permission-mode",
                "bypassPermissions",
                "--allow-dangerously-skip-permissions",
                "--model",
                "sonnet",
                "--effort",
                "medium",
                "--system-prompt-snapshot",
                "off",
                "--session-id",
                "00000000-0000-4000-8000-000000000000",
            ]
        );
    }

    /// Auto mode drops the bypass flag, and the model sees exec with the
    /// MCP prefix so the server reviews it.
    #[tokio::test]
    async fn auto_mode_asks_for_review_and_keeps_the_prefix() {
        let mut options = ClaudeCodeOptions::new(
            "/tmp/project",
            Model::Opus,
            Effort::Medium,
            PermissionMode::Auto,
            uuid::uuid!("00000000-0000-4000-8000-000000000000"),
        );
        let args = options.args();
        assert!(
            args.windows(2)
                .any(|args| args == ["--permission-mode", "auto"])
        );
        assert!(!args.iter().any(|arg| arg.contains("dangerously")));
        async fn no_prefix(options: &ClaudeCodeOptions) -> bool {
            let command = options.command().await.unwrap();
            command
                .as_std()
                .get_envs()
                .any(|(name, _)| name == "CLAUDE_AGENT_SDK_MCP_NO_PREFIX")
        }
        assert!(!no_prefix(&options).await);
        options.permission_mode = PermissionMode::Bypass;
        assert!(no_prefix(&options).await);
    }

    #[test]
    fn passes_each_model_by_its_cli_alias() {
        for (model, alias) in [
            (Model::Opus, "opus"),
            (Model::Sonnet, "sonnet"),
            (Model::Fable, "fable"),
            (Model::Haiku, "haiku"),
        ] {
            let options = ClaudeCodeOptions::new(
                "/tmp/project",
                model,
                Effort::Max,
                PermissionMode::Bypass,
                uuid::uuid!("00000000-0000-4000-8000-000000000000"),
            );
            let args = options.args();
            assert!(
                args.windows(2).any(|args| args == ["--model", alias]),
                "{model:?}: {args:?}"
            );
            assert!(args.windows(2).any(|args| args == ["--effort", "max"]));
        }
    }

    #[test]
    fn builds_fork_at_message_args() {
        let mut options = ClaudeCodeOptions::new(
            "/tmp/project",
            Model::Sonnet,
            Effort::Medium,
            PermissionMode::Bypass,
            uuid::uuid!("00000000-0000-4000-8000-000000000002"),
        );
        options.session = Session::Fork {
            session_id: uuid::uuid!("00000000-0000-4000-8000-000000000002"),
            source_session_id: uuid::uuid!("00000000-0000-4000-8000-000000000001"),
            resume_at: uuid::uuid!("00000000-0000-4000-8000-000000000003"),
        };

        let args = options.args();
        assert!(
            args.windows(2)
                .any(|args| args == ["--resume", "00000000-0000-4000-8000-000000000001"])
        );
        assert!(args.iter().any(|arg| arg == "--fork-session"));
        assert!(
            args.iter()
                .any(|arg| { arg == "--resume-session-at=00000000-0000-4000-8000-000000000003" })
        );
        assert!(
            args.iter()
                .any(|arg| arg == "--session-id=00000000-0000-4000-8000-000000000002")
        );
    }

    #[test]
    fn builds_user_message() {
        assert_eq!(
            serde_json::to_value(protocol::InputMessage::user("hello")).unwrap(),
            json!({
                "type": "user",
                "session_id": "",
                "message": {
                    "role": "user",
                    "content": [{"type": "text", "text": "hello"}],
                },
                "parent_tool_use_id": null,
                "uuid": null,
            })
        );
    }

    #[test]
    fn builds_user_message_with_base64_image() {
        let message = protocol::InputMessage::user_content_with_uuid(
            vec![
                protocol::InputContent::Text {
                    text: "inspect".to_owned(),
                },
                protocol::InputContent::image("image/jpeg".to_owned(), "AQID".to_owned()),
            ],
            "prompt-1".to_owned(),
        );
        let value = serde_json::to_value(message).unwrap();
        assert_eq!(
            value["message"]["content"][1],
            json!({
                "type": "image",
                "source": {"type":"base64", "media_type":"image/jpeg", "data":"AQID"}
            })
        );
    }

    #[test]
    fn parses_assistant_event() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "assistant",
            "session_id": "00000000-0000-4000-8000-000000000001",
            "message": {
                "content": [
                    {"type": "text", "text": "hello"},
                    {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "pwd"}},
                    {"type": "text", "text": " world"}
                ]
            }
        }))
        .unwrap();

        let protocol::ClaudeEvent::Assistant(message) = event else {
            panic!("expected assistant event");
        };
        assert_eq!(
            message.session_id,
            Some(uuid::uuid!("00000000-0000-4000-8000-000000000001"))
        );
        assert_eq!(message.text(), "hello world");
        assert!(matches!(
            &message.message.content[1],
            protocol::AssistantContent::ToolUse {
                id,
                name,
                input,
            } if id == "toolu_1"
                && name == "Bash"
                && input["command"] == "pwd"
        ));
    }

    #[test]
    fn parses_assistant_thinking_event() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "assistant",
            "message": {
                "model": "claude-fable-5",
                "id": "msg_012GScG8H33PDS5vpbdZ11kY",
                "type": "message",
                "role": "assistant",
                "content": [{
                    "type": "thinking",
                    "thinking": "",
                    "signature": "CAISvwMKYggPGAIq"
                }],
                "stop_reason": null,
                "usage": {"input_tokens": 2, "output_tokens": 4}
            },
            "parent_tool_use_id": null,
            "session_id": "b1dcda9c-a439-4dd5-b76b-10bec779996c",
            "uuid": "83f8bc79-9c3f-4271-b834-e81d82fbc319",
            "request_id": "req_011CcgmqLKAkdDsusvzJDNFY"
        }))
        .unwrap();

        let protocol::ClaudeEvent::Assistant(message) = event else {
            panic!("expected assistant event");
        };
        assert!(matches!(
            &message.message.content[0],
            protocol::AssistantContent::Thinking { thinking, signature }
                if thinking.is_empty() && signature.as_deref() == Some("CAISvwMKYggPGAIq")
        ));
    }

    #[test]
    fn parses_result_event() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "result",
            "subtype": "error_max_turns",
            "is_error": true,
            "errors": ["too many turns"],
        }))
        .unwrap();

        let protocol::ClaudeEvent::Result(message) = event else {
            panic!("expected result event");
        };
        assert_eq!(message.subtype, protocol::ResultSubtype::ErrorMaxTurns);
        assert!(message.is_error);
        assert_eq!(message.errors, ["too many turns"]);
    }

    #[test]
    fn failed_results_preserve_api_and_cli_explanations() {
        for (wire, expected) in [
            // Claude reports quota failures as a successful CLI execution.
            (
                json!({
                    "subtype": "success",
                    "is_error": true,
                    "result": "You've hit your session limit · resets 5:30pm (UTC)"
                }),
                "You've hit your session limit · resets 5:30pm (UTC)",
            ),
            (
                json!({
                    "subtype": "error_during_execution",
                    "is_error": true,
                    "errors": ["first failure", "second failure"],
                    "result": "less specific result"
                }),
                "first failure\nsecond failure",
            ),
            (
                json!({
                    "subtype": "success",
                    "is_error": true,
                    "errors": [" ", ""],
                    "result": "API unavailable"
                }),
                "API unavailable",
            ),
            (
                json!({
                    "subtype": "error_max_turns",
                    "is_error": true,
                    "errors": [],
                    "result": " "
                }),
                "Claude Code reached its turn limit",
            ),
            (
                json!({"subtype": "success", "is_error": true}),
                "Claude Code reported an error without details",
            ),
        ] {
            let message: protocol::ResultMessage = serde_json::from_value(wire).unwrap();
            assert!(message.is_error);
            assert_eq!(message.failure_message(), expected);
        }
    }

    #[test]
    fn parses_control_response_event() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "control_response",
            "response": {
                "request_id": "request-1",
                "subtype": "success",
            },
        }))
        .unwrap();

        let protocol::ClaudeEvent::ControlResponse(message) = event else {
            panic!("expected control response event");
        };
        assert_eq!(message.response.request_id, "request-1");
        assert_eq!(message.response.subtype, "success");
        assert_eq!(message.response.error, None);
        assert_eq!(message.response.response, None);
    }

    #[test]
    fn parses_interrupt_receipt() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "control_response",
            "response": {
                "request_id": "request-1",
                "subtype": "success",
                "response": {"still_queued": ["prompt-2"]}
            }
        }))
        .unwrap();
        let protocol::ClaudeEvent::ControlResponse(message) = event else {
            panic!("expected control response event");
        };
        assert_eq!(
            message.response.response.unwrap()["still_queued"][0],
            "prompt-2"
        );
    }

    #[test]
    fn parses_rate_limit_event_without_body() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed",
                "resetsAt": 1783173000,
                "rateLimitType": "five_hour",
                "overageStatus": "rejected",
                "overageDisabledReason": "org_level_disabled",
                "isUsingOverage": false
            },
            "uuid": "7850a2a7-37f3-4b5d-9bb6-4aebf33231d5",
            "session_id": "b1dcda9c-a439-4dd5-b76b-10bec779996c"
        }))
        .unwrap();

        assert!(matches!(event, protocol::ClaudeEvent::RateLimitEvent(_)));
    }

    #[test]
    fn parses_rate_limit_utilization() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed",
                "resetsAt": 1783173000,
                "rateLimitType": "seven_day_fable",
                "utilization": 0.496
            }
        }))
        .unwrap();
        let protocol::ClaudeEvent::RateLimitEvent(event) = event else {
            panic!("expected rate limit event");
        };
        assert_eq!(
            event.rate_limit_info.rate_limit_type.as_deref(),
            Some("seven_day_fable")
        );
        assert_eq!(event.rate_limit_info.resets_at, Some(1_783_173_000));
        assert_eq!(event.rate_limit_info.utilization, Some(0.496));
        assert!(!event.rate_limit_info.rejected(), "still allowed");
    }

    #[test]
    fn a_rejected_rate_limit_says_the_allowance_is_used_up() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "rejected",
                "resetsAt": 1783173000,
                "rateLimitType": "five_hour"
            }
        }))
        .unwrap();
        let protocol::ClaudeEvent::RateLimitEvent(event) = event else {
            panic!("expected rate limit event");
        };
        assert!(event.rate_limit_info.rejected());
        assert_eq!(event.rate_limit_info.resets_at, Some(1_783_173_000));
    }

    #[test]
    fn ignores_unknown_top_level_event() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "future_sdk_event",
            "payload": {"new": true}
        }))
        .unwrap();

        assert!(matches!(event, protocol::ClaudeEvent::Other));
    }

    #[test]
    fn rejects_malformed_known_event() {
        let error = serde_json::from_value::<protocol::ClaudeEvent>(json!({
            "type": "assistant",
            "session_id": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap_err();

        assert!(error.to_string().contains("missing field `message`"));
    }

    #[test]
    fn preserves_tool_result_error_status_during_projection_round_trip() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_1",
                    "content": "command failed",
                    "is_error": true
                }]
            }
        }))
        .unwrap();
        let protocol::ClaudeEvent::User(message) = event else {
            panic!("expected user event");
        };

        assert_eq!(
            serde_json::to_value(message.message.unwrap()).unwrap()["content"][0]["is_error"],
            true
        );
    }

    #[test]
    fn parses_system_compact_boundary_event() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "compact_boundary",
            "content": "Conversation compacted",
            "compactMetadata": {
                "trigger": "manual",
                "preTokens": 411842,
                "postTokens": 7797
            },
            "uuid": "1d31a2a9-8361-4561-afac-fdd5f9216d1c",
            "session_id": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap();

        let protocol::ClaudeEvent::System(protocol::SystemMessage::CompactBoundary {
            compact_metadata,
            ..
        }) = event
        else {
            panic!("expected system event");
        };
        let metadata = compact_metadata.expect("compact metadata");
        assert_eq!(metadata.trigger.as_deref(), Some("manual"));
        assert_eq!(metadata.pre_tokens, Some(411842));
        assert_eq!(metadata.post_tokens, Some(7797));
    }

    #[test]
    fn parses_observed_system_subtypes() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "init",
            "session_id": "00000000-0000-4000-8000-000000000001",
            "capabilities": ["interrupt_receipt_v1"]
        }))
        .unwrap();
        assert!(matches!(
            event,
            protocol::ClaudeEvent::System(protocol::SystemMessage::Init {
                session_id: Some(_),
                ..
            })
        ));

        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "turn_duration",
            "durationMs": 362188,
            "messageCount": 4,
            "session_id": "00000000-0000-4000-8000-000000000001",
            "uuid": "00000000-0000-4000-8000-000000000002"
        }))
        .unwrap();
        assert!(matches!(
            event,
            protocol::ClaudeEvent::System(protocol::SystemMessage::TurnDuration {
                duration_ms: Some(362188),
                message_count: Some(4),
                ..
            })
        ));

        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "away_summary",
            "content": "summary",
            "sessionId": "00000000-0000-4000-8000-000000000001"
        }))
        .unwrap();
        assert!(matches!(
            event,
            protocol::ClaudeEvent::System(protocol::SystemMessage::AwaySummary {
                content: Some(content),
                ..
            }) if content == "summary"
        ));

        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "local_command",
            "content": "<command-name>/resume</command-name>",
            "level": "info"
        }))
        .unwrap();
        assert!(matches!(
            event,
            protocol::ClaudeEvent::System(protocol::SystemMessage::LocalCommand {
                level: Some(level),
                ..
            }) if level == "info"
        ));

        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "api_error",
            "level": "error",
            "error": {"message": "rate limited"},
            "retryAttempt": 2,
            "retryInMs": 1000,
            "maxRetries": 5
        }))
        .unwrap();
        assert!(matches!(
            event,
            protocol::ClaudeEvent::System(protocol::SystemMessage::ApiError {
                retry_attempt: Some(2),
                retry_in_ms: Some(1000),
                max_retries: Some(5),
                ..
            })
        ));

        // The stream's own word for a retry: snake_case, unlike the rest.
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "api_retry",
            "attempt": 3,
            "max_retries": 10,
            "retry_delay_ms": 2210.5,
            "error_status": 529,
            "error": "server_error",
            "session_id": "00000000-0000-4000-8000-000000000001",
            "uuid": "u"
        }))
        .unwrap();
        assert!(matches!(
            event,
            protocol::ClaudeEvent::System(protocol::SystemMessage::ApiRetry {
                attempt: Some(3),
                max_retries: Some(10),
                retry_delay_ms: Some(delay),
                error_status: Some(529),
                error: Some(serde_json::Value::String(ref error)),
                session_id: Some(_),
                ..
            }) if delay == 2210.5 && error == "server_error"
        ));
        let timeout: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "api_retry",
            "attempt": 1,
            "max_retries": 10,
            "retry_delay_ms": 500,
            "error_status": null,
            "error": "unknown"
        }))
        .unwrap();
        assert!(matches!(
            timeout,
            protocol::ClaudeEvent::System(protocol::SystemMessage::ApiRetry {
                error_status: None,
                ..
            })
        ));

        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "system",
            "subtype": "informational",
            "content": "Unknown command",
            "level": "warning",
            "sessionKind": "primary"
        }))
        .unwrap();
        assert!(matches!(
            event,
            protocol::ClaudeEvent::System(protocol::SystemMessage::Informational {
                level: Some(level),
                session_kind: Some(kind),
                ..
            }) if level == "warning" && kind == "primary"
        ));
    }

    #[test]
    fn parses_synthetic_user_replay_with_string_content() {
        let event: protocol::ClaudeEvent = serde_json::from_value(json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": "This session is being continued from a previous conversation."
            },
            "session_id": "5050cd3e-a4d6-4d2f-bf2c-1e0982515411",
            "parent_tool_use_id": null,
            "uuid": "95c8ed9e-05b1-4cf8-95fd-99c8f9e4934b",
            "timestamp": "2026-07-04T19:01:59.790Z",
            "isReplay": false,
            "isSynthetic": true
        }))
        .unwrap();

        let protocol::ClaudeEvent::User(message) = event else {
            panic!("expected user event");
        };
        assert_eq!(message.is_synthetic, Some(true));
        let content = &message.message.expect("user message").content;
        assert_eq!(
            content,
            &[protocol::OutputContent::Text {
                text: "This session is being continued from a previous conversation.".to_owned()
            }]
        );
    }
}

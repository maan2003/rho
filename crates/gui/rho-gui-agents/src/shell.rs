//! A workset's shell (`agents.Shell`): one line at a time, every command
//! so far with its output under it as text, and the host's prompt with the
//! line being typed at the bottom. The shell is the host's: closing the
//! screen leaves it running, and opening it again attaches to it.
//!
//! `i` types; `enter` runs the line, the prompt reading `[sending] ` until
//! the host has it; `up`/`ctrl-p` and `down`/`ctrl-n` recall earlier
//! commands; `ctrl-c` interrupts, `ctrl-d` on an empty line ends input;
//! `alt-enter`, `alt-a` and `alt-q` answer a paused pager. In `NOR`,
//! `j`/`k` move over the commands run and `enter` recalls one.

use std::rc::Rc;
use std::time::Duration;

use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_types::{AgentId, UnixMs};
use rho_agents_client::address::AgentAddress;
use rho_agents_client::steering::NOT_ATTACHED;
use rho_dealer::Addressed as _;
use rho_gui_editor::{Editor, Height, NormalKey, Options, use_editor};
use rho_gui_frame::{
    Behaviour, Command, Frame, Heading, Keyed, Mode, Prompt, ScreenProps, Spelling, Target,
    use_frame, use_here, use_screen,
};
use rho_shell_view::channel::{ShellChannel, ShellSubmission};
use rho_shell_view::protocol::{
    PagerAction, ShellClientFrame, ShellExecution, ShellExecutionState, ShellState, command_fits,
};
use rho_shell_view::state::{Applied, Broken};

use crate::model::Model;
use crate::screen::{Move, Scroller};
use crate::steer::{self, Ask, Then, answered};

pub static OPEN_SHELL: Spelling = Spelling {
    name: "open shell",
    aliases: &[("shell", 9), ("command line", 6), ("run command", 5)],
    argument: None,
};

pub static CLOSE_SHELL: Spelling = Spelling {
    name: "close shell",
    aliases: &[("end shell", 8), ("exit shell", 8)],
    argument: None,
};

/// `open shell` and `close shell`, on the workset in context.
pub fn commands(frame: Frame, model: Model) -> Vec<Command> {
    let here = Rc::new(steer::here(frame, model));
    let row = steer::with_names(frame, model, |names| match &here.work {
        rho_chat::work::Target::One(lead) => Target::Here(names.work_name(*lead).work()),
        _ => Target::Pick("workset"),
    });
    let open: Then = steer::reached(
        model,
        Rc::new(|frame, agent| frame.open(AgentAddress::shell(agent).address())),
    );
    let close: Then = steer::reached(
        model,
        Rc::new(move |frame, agent| {
            let Some(link) = model.host_link(agent) else {
                frame.echo(NOT_ATTACHED);
                return;
            };
            answered(
                frame,
                rho_shell_view::channel::close(&link, agent.encoded()),
                move |closed| match closed {
                    Ok(()) => frame.echo("shell closed"),
                    Err(error) => frame.echo(format!("close shell: {error:#}")),
                },
            );
        }),
    );
    let command = |spelling: &'static Spelling, then: Then| {
        let here = here.clone();
        Command::new(spelling, move |frame, _, _| {
            steer::choose(frame, model, &here.work, Ask::Workset, then.clone())
        })
        .target(row.clone())
    };
    vec![command(&OPEN_SHELL, open), command(&CLOSE_SHELL, close)]
}

/// Where the connection to the host's shell stands.
#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Connecting,
    Live,
    /// A line is on its way; the host has not said it took it.
    Sending,
    Exited(Option<i32>),
    Disconnected,
    /// It never attached.
    Refused(String),
}

/// One attachment to the host's shell, as the screen holds it.
struct Session {
    state: ShellState,
    phase: Phase,
    submit: Option<tokio::sync::mpsc::Sender<ShellSubmission>>,
    control: Option<tokio::sync::mpsc::Sender<ShellClientFrame>>,
    /// An earlier command on the line, by its execution, and the line it
    /// stood in for.
    recalled: Option<(u64, String)>,
}

impl Session {
    fn new() -> Self {
        Self {
            state: ShellState::default(),
            phase: Phase::Connecting,
            submit: None,
            control: None,
            recalled: None,
        }
    }

    fn running_since(&self) -> Option<UnixMs> {
        if self.phase != Phase::Live {
            return None;
        }
        self.state
            .executions
            .iter()
            .rev()
            .find_map(|execution| match execution.state {
                ShellExecutionState::Running { since } => Some(since),
                _ => None,
            })
    }

    /// What the prompt before the line reads.
    fn prompt(&self) -> String {
        match &self.phase {
            Phase::Connecting => "connecting… ".to_owned(),
            Phase::Sending => "[sending] ".to_owned(),
            Phase::Exited(Some(status)) => format!("[shell exited {status}] "),
            Phase::Exited(None) => "[shell exited] ".to_owned(),
            Phase::Disconnected => "[shell disconnected] ".to_owned(),
            Phase::Refused(_) => String::new(),
            Phase::Live => match self.running_since() {
                Some(since) => format!(
                    "running · {}s ",
                    UnixMs::now().saturating_duration_since(since) / 1000
                ),
                None if self.state.prompt.is_empty() => "> ".to_owned(),
                None => self.state.prompt.clone(),
            },
        }
    }

    fn lose(&mut self) {
        if matches!(self.phase, Phase::Exited(_)) {
            return;
        }
        self.phase = Phase::Disconnected;
        self.submit = None;
        self.control = None;
    }

    fn send(&self, frame: ShellClientFrame) {
        if let Some(control) = &self.control {
            let _ = control.try_send(frame);
        }
    }

    /// Answers the newest paused pager.
    fn pager(&self, action: PagerAction) {
        if let Some(pager) = self.state.pagers.last() {
            self.send(ShellClientFrame::PagerAction {
                execution: pager.execution,
                pager: pager.pager,
                page: pager.page,
                action,
            });
        }
    }
}

/// A queued command has no row yet and cannot be recalled.
fn ran(state: &ShellState) -> impl DoubleEndedIterator<Item = &ShellExecution> {
    state
        .executions
        .iter()
        .filter(|execution| !matches!(execution.state, ShellExecutionState::Queued))
}

/// What a paused pager says, the newest naming the keys that answer it.
fn pager_lines(state: &ShellState) -> Vec<String> {
    let newest = state.pagers.len().saturating_sub(1);
    state
        .pagers
        .iter()
        .enumerate()
        .map(|(index, pager)| {
            let tail = if index == newest {
                "Alt-Enter more · Alt-A all · Alt-Q stop"
            } else {
                "shortcuts target the newest paused pager"
            };
            format!(
                "[pager for execution {} paused on page {} after {} lines / {} bytes — {tail}]",
                pager.execution, pager.page, pager.lines, pager.bytes
            )
        })
        .collect()
}

/// The command to put on the line for a recall from `old` (`None`: the
/// line itself), `previous` or next; `None` when there is none that way.
fn recall(state: &ShellState, old: Option<u64>, previous: bool) -> Option<Option<(u64, String)>> {
    let mut commands = ran(state).filter(|execution| !execution.command.is_empty());
    if previous {
        let found = commands
            .rev()
            .find(|execution| old.is_none_or(|id| execution.execution < id))?;
        return Some(Some((found.execution, found.command.clone())));
    }
    let old = old?;
    Some(
        commands
            .find(|execution| execution.execution > old)
            .map(|execution| (execution.execution, execution.command.clone())),
    )
}

#[allow(non_snake_case)]
pub fn ShellScreen(ScreenProps { address }: ScreenProps) -> Element {
    let frame = use_frame();
    let model = use_hook(|| {
        frame
            .published::<Model>()
            .expect("the agents model is published")
    });
    let agent = use_hook(|| AgentAddress::from_address(&address).map(|at| at.agent));
    let Some(agent) = agent else {
        return rsx! { div { class: "gone", "nothing is at {address}" } };
    };
    let session = use_signal(Session::new);
    let editor = use_editor(|| Options::new("", Height::Line));
    let cursor = use_signal(|| None::<usize>);
    let mut tick = use_signal(|| 0u64);
    let scroller = Scroller::use_new();
    // The shell is dialled once the agent's host is online: a window that
    // opens on it attaches its hosts after, and they connect later still.
    let online = use_memo(move || model.online(frame, agent));
    let mut dialled = use_signal(|| false);
    use_effect(move || {
        if online() && !*dialled.peek() {
            dialled.set(true);
            attach(frame, model, agent, session, scroller);
        }
    });

    let held = use_here();
    let here = use_screen(move || {
        Behaviour::new()
            .keys(move |key, mode| {
                keys(
                    key, mode, held.mode, frame, session, editor, cursor, scroller,
                )
            })
            .selecting(move || editor.extending())
    });
    use_hook(move || {
        spawn(async move {
            loop {
                let _ = frame
                    .runtime()
                    .spawn(async { tokio::time::sleep(Duration::from_secs(1)).await })
                    .await;
                if here.shown() && session.peek().running_since().is_some() {
                    tick += 1;
                }
            }
        });
    });
    let _ = tick();
    let title = steer::with_names(frame, model, |names| {
        rho_agents_client::work_name::tool_title(
            &names.work_name(agent).work(),
            &rho_agents_client::address::Part::Shell,
        )
    });
    let session = session.read();
    let typing = (here.mode)() == Mode::Insert;
    let at = cursor();
    let ran: Vec<(String, String, String)> = ran(&session.state)
        .map(|execution| {
            (
                execution.prompt.clone(),
                execution.command.clone(),
                execution.output.clone(),
            )
        })
        .collect();
    let pagers = pager_lines(&session.state);
    let prompt = session.prompt();
    let refused = match &session.phase {
        Phase::Refused(why) => Some(why.clone()),
        _ => None,
    };
    let terminal = session.state.terminal_output.clone();
    rsx! {
        div { class: "agents-page agents-shell",
            Heading { title }
            div { class: "agents-scroll",
                onmounted: move |event| scroller.mounted(event.data()),
                div { class: "agents-column",
                    if let Some(why) = refused {
                        div { class: "agents-failed", "{why}" }
                    }
                    if !terminal.is_empty() {
                        div { class: "out", "{expand_tabs(&terminal)}" }
                    }
                    for (index, (prompt, command, output)) in ran.into_iter().enumerate() {
                        div {
                            key: "{index}",
                            class: if at == Some(index) { "agents-step current" } else { "agents-step" },
                            onmounted: move |event| scroller.item(format!("ran-{index}"), event.data()),
                            div {
                                if at == Some(index) {
                                    span { class: "shell-prompt point", "{prompt}" }
                                } else {
                                    span { class: "shell-prompt", "{prompt}" }
                                }
                                span { class: "ran", "{command}" }
                            }
                            if !output.is_empty() {
                                div { class: "out", "{expand_tabs(&output)}" }
                            }
                        }
                    }
                    for line in pagers {
                        div { class: "note", "{line}" }
                    }
                    div { class: "input",
                        onmounted: move |event| scroller.item("input".to_owned(), event.data()),
                        span { class: "shell-prompt", "{prompt}" }
                        Editor { editor, caret: typing || at.is_none(), class: "line-editor" }
                    }
                }
            }
        }
    }
}

/// Attaches to the agent's shell, starting it when none runs, and folds
/// in what the host says of it until it ends or the host drops.
fn attach(
    frame: Frame,
    model: Model,
    agent: AgentId,
    mut session: Signal<Session>,
    scroller: Scroller,
) {
    let Some(link) = model.host_link(agent) else {
        return;
    };
    answered(
        frame,
        rho_shell_view::channel::open(&link, agent.encoded()),
        move |opened| match opened {
            Err(error) => session.write().phase = Phase::Refused(format!("open shell: {error:#}")),
            Ok(ShellChannel {
                mut frames,
                submit,
                control,
            }) => {
                {
                    let mut session = session.write();
                    session.phase = Phase::Live;
                    session.submit = Some(submit);
                    session.control = Some(control);
                }
                spawn(async move {
                    while let Some(told) = frames.next().await {
                        let mut held = session.write();
                        match held.state.apply(told) {
                            Err(Broken) => {
                                held.lose();
                                return;
                            }
                            Ok(Applied::Exited { status }) => {
                                held.phase = Phase::Exited(status);
                                held.submit = None;
                                held.control = None;
                                return;
                            }
                            Ok(Applied::Changed) => {}
                        }
                        drop(held);
                        scroller.to_end();
                    }
                    session.write().lose();
                });
            }
        },
    );
}

/// Runs the line: it leaves the line at once, and comes back to it if the
/// host never takes it.
fn submit(mut session: Signal<Session>, mut editor: rho_gui_editor::TextEditor) {
    let command = editor.text();
    let mut held = session.write();
    if held.phase != Phase::Live || !command_fits(&command) {
        return;
    }
    let Some(submit) = held.submit.clone() else {
        return;
    };
    let (accepted, taken) = tokio::sync::oneshot::channel();
    match submit.try_send(ShellSubmission {
        command: command.clone(),
        accepted,
    }) {
        Ok(()) => {
            held.phase = Phase::Sending;
            held.recalled = None;
            drop(held);
            editor.set_text("");
            spawn(async move {
                let took = taken.await.is_ok();
                let mut held = session.write();
                if took {
                    if held.phase == Phase::Sending {
                        held.phase = Phase::Live;
                    }
                } else {
                    // What did not reach the host goes back on the line.
                    let draft = editor.text();
                    let restored = if draft.is_empty() {
                        command
                    } else {
                        format!("{command}\n{draft}")
                    };
                    editor.set_text(&restored);
                    held.lose();
                }
            });
        }
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => held.lose(),
        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
    }
}

/// Puts an earlier (or later) command on the line.
fn step_recall(
    mut session: Signal<Session>,
    mut editor: rho_gui_editor::TextEditor,
    previous: bool,
) {
    let mut held = session.write();
    if held.phase != Phase::Live {
        return;
    }
    let old = held.recalled.as_ref().map(|(id, _)| *id);
    match recall(&held.state, old, previous) {
        Some(Some((id, command))) => {
            let draft = held
                .recalled
                .take()
                .map_or_else(|| editor.text(), |(_, draft)| draft);
            held.recalled = Some((id, draft));
            drop(held);
            editor.set_text(&command);
        }
        Some(None) => {
            if let Some((_, draft)) = held.recalled.take() {
                drop(held);
                editor.set_text(&draft);
            }
        }
        None => {}
    }
}

fn keys(
    key: &KeyboardData,
    mode: Mode,
    modes: Signal<Mode>,
    frame: Frame,
    session: Signal<Session>,
    mut editor: rho_gui_editor::TextEditor,
    mut cursor: Signal<Option<usize>>,
    scroller: Scroller,
) -> Keyed {
    let modifiers = key.modifiers();
    let ctrl = modifiers.ctrl();
    let alt = modifiers.alt();
    let typed = match key.key() {
        Key::Character(c) => Some(c),
        _ => None,
    };
    if mode == Mode::Insert {
        match (key.key(), typed.as_deref()) {
            (Key::Named(NamedKey::Enter), _) if alt => session.peek().pager(PagerAction::Continue),
            (_, Some("a")) if alt => session.peek().pager(PagerAction::Drain),
            (_, Some("q")) if alt => session.peek().pager(PagerAction::Quit),
            (Key::Named(NamedKey::Enter), _) if !modifiers.shift() => submit(session, editor),
            (Key::Named(NamedKey::ArrowUp), _) => step_recall(session, editor, true),
            (_, Some("p")) if ctrl => step_recall(session, editor, true),
            (Key::Named(NamedKey::ArrowDown), _) => step_recall(session, editor, false),
            (_, Some("n")) if ctrl => step_recall(session, editor, false),
            (_, Some("c")) if ctrl => session.peek().send(ShellClientFrame::Interrupt),
            // A literal escape in the line, which `escape`, back to the
            // window's keys, never types.
            (Key::Named(named), _) if named == rho_gui_frame::keys::os::PHYSICAL_ESCAPE => {
                let at = editor.caret();
                editor.insert(at, "\u{1b}");
            }
            (_, Some("d")) if ctrl => {
                if editor.text().is_empty() {
                    session.peek().send(ShellClientFrame::Eof);
                }
            }
            _ => return Keyed::Passed,
        }
        return Keyed::Handled;
    }
    let count = ran(&session.peek().state).count();
    if typed.as_deref() == Some("i") && !ctrl && !alt {
        write(modes, editor, scroller);
        return Keyed::Handled;
    }
    if matches!(key.key(), Key::Named(NamedKey::Enter)) {
        // `enter` on an earlier command puts it on the line, unrun.
        if let Some(at) = cursor() {
            let command = ran(&session.peek().state)
                .nth(at)
                .map(|execution| execution.command.clone());
            if let Some(command) = command {
                editor.set_text(&command);
            }
            cursor.set(None);
        }
        write(modes, editor, scroller);
        return Keyed::Handled;
    }
    if let Some(step) = Move::of(key, 10) {
        let from = cursor().unwrap_or(count);
        let to = match step {
            Move::By(by) => from.checked_add_signed(by).map(|at| at.min(count)),
            Move::First => Some(0),
            Move::Last => Some(count),
        }
        .unwrap_or(0);
        // Past the last command is the line itself.
        let to = (to < count).then_some(to);
        cursor.set(to);
        match to {
            Some(at) => scroller.reveal(&format!("ran-{at}")),
            None => scroller.reveal("input"),
        }
        return Keyed::Handled;
    }
    match editor.normal_key(key) {
        NormalKey::Passed => Keyed::Passed,
        NormalKey::Select => {
            frame.ask(Prompt::select_within(move |text| {
                let mut editor = editor;
                editor.select_within(text)
            }));
            Keyed::Handled
        }
        NormalKey::Handled | NormalKey::Insert => Keyed::Handled,
    }
}

/// Puts the keys on the line.
fn write(mut mode: Signal<Mode>, editor: rho_gui_editor::TextEditor, scroller: Scroller) {
    mode.set(Mode::Insert);
    editor.focus();
    scroller.reveal("input");
}

/// `text` with each tab spread to the next stop of 8 columns, as a
/// terminal shows it: the window draws a tab as no glyph.
fn expand_tabs(text: &str) -> String {
    if !text.contains('\t') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut column = 0;
    for ch in text.chars() {
        match ch {
            '\t' => {
                let spaces = 8 - column % 8;
                out.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            '\n' => {
                out.push(ch);
                column = 0;
            }
            _ => {
                out.push(ch);
                column += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_stop_every_eight_columns_from_each_line_start() {
        assert_eq!(expand_tabs("a\tb"), "a       b");
        assert_eq!(expand_tabs("abcdefgh\tx"), "abcdefgh        x");
        assert_eq!(expand_tabs("abc\n\tz"), "abc\n        z");
        assert_eq!(expand_tabs("ab\t\tc"), format!("ab{}c", " ".repeat(14)));
    }

    fn ran(execution: u64, command: &str) -> ShellExecution {
        ShellExecution {
            execution,
            command: command.to_owned(),
            prompt: "> ".to_owned(),
            cwd: "/w".to_owned(),
            state: ShellExecutionState::Finished { status: 0 },
            output: String::new(),
            styles: Vec::new(),
        }
    }

    /// `up` walks back through the commands run, newest first, and `down`
    /// walks forward and then back to the line itself; a queued command,
    /// not yet run, is never recalled.
    #[test]
    fn recall_walks_the_commands_run_and_returns_to_the_line() {
        let mut queued = ran(4, "make");
        queued.state = ShellExecutionState::Queued;
        let state = ShellState {
            executions: vec![ran(1, "ls"), ran(2, ""), ran(3, "git status"), queued],
            ..Default::default()
        };
        assert_eq!(
            recall(&state, None, true),
            Some(Some((3, "git status".into())))
        );
        assert_eq!(recall(&state, Some(3), true), Some(Some((1, "ls".into()))));
        assert_eq!(recall(&state, Some(1), true), None, "nothing older");
        assert_eq!(
            recall(&state, Some(1), false),
            Some(Some((3, "git status".into())))
        );
        assert_eq!(
            recall(&state, Some(3), false),
            Some(None),
            "back to the line"
        );
        assert_eq!(
            recall(&state, None, false),
            None,
            "down on the line does nothing"
        );
    }
}

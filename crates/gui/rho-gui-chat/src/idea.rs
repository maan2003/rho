//! `chat:idea`: the idea being written, as rho-gui wrote it: its `to:`,
//! `in:` and `on:` lines over its words, which fill the screen. `write
//! idea` (`ctrl-alt-m`, `i` on the desk) opens it addressed to the project
//! of the screen the user is on; over the idea it chooses the project.
//! The `to:` line completes against existing projects. The `in:` and `on:`
//! lines show the project's mode and runtime as quiet hints until the user
//! writes on them: an untouched line sends nothing, so the host keeps a
//! standing agent's runtime as it is.
//!
//! The idea is the mailbox's ([`Mailbox::idea`]), kept beside the thread
//! drafts across restarts until it is sent. Sending (`ctrl-enter`) hands it
//! to the outbox and clears it at once, so a second idea can be written
//! while the first waits for its host; the sent idea is a place
//! (`pending-idea:`, [`crate::pending`]) until its host gives it a thread.
//!
//! The lines always type (`INS`); the words are a modal buffer, as a
//! note's. `shift-tab` goes to the next line, `enter` on a line chooses
//! from what it can say, `ctrl-g` closes the screen from any mode and the
//! idea stays for next time.

use std::rc::Rc;

use dioxus_native::prelude::dioxus_html::input_data::keyboard_types::NamedKey;
use dioxus_native::prelude::*;
use rho_agent_types::{ProjectMode, ProjectName, RuntimeCatalogue, RuntimeLabel};
use rho_chat::ThreadId;
use rho_chat::cache::IdeaDraft;
use rho_chat::mailbox::{IdeaMail, Mailbox};
use rho_chat::names::{self, ProjectNames};
use rho_dealer::Addressed as _;
use rho_gui_editor::{Editor, Height, NormalKey, Options, TextEditor, use_editor};
use rho_gui_frame::{
    Address, Answer, Behaviour, Frame, Heading, Keyed, Mode, Prompt, ScreenProps, Shape, use_frame,
    use_here, use_screen, use_shown_memo,
};

use crate::projects::{Created, NEW_PROJECT, NewProject, ask_project, new_project_address};
use crate::{deliver, use_mailbox};

/// The kind of chat's own screens, which no host holds.
pub(crate) const KIND: &str = "chat";

/// The idea's screen. A device writes one idea at a time.
pub(crate) fn address() -> Address {
    Address::new(KIND, "idea")
}

/// One of the idea's lines, or its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    To,
    In,
    On,
    Words,
}

impl Line {
    /// The line `shift-tab` goes to.
    fn next(self) -> Self {
        match self {
            Self::To => Self::In,
            Self::In => Self::On,
            Self::On => Self::Words,
            Self::Words => Self::To,
        }
    }
}

/// The line a choice made in a prompt hands the keys to, typing, until the
/// idea's screen takes it. Chat's, so a prompt answered anywhere reaches
/// the screen.
#[derive(Clone, Copy)]
pub(crate) struct Wanted(pub(crate) Signal<Option<Line>>);

/// A project an idea can go to, as the `to:` line names it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct IdeaProject {
    pub(crate) thread: ThreadId,
    /// Its address as the window shows it: `tide`, or `tide@lab` while
    /// another host has a `tide` too.
    pub(crate) name: String,
    /// Its address with its host, `tide@lab`, which always names it.
    qualified: String,
    runtime: RuntimeLabel,
    mode: ProjectMode,
}

impl IdeaProject {
    /// Whether the typed address names this project, in either form.
    fn answers(&self, typed: &str) -> bool {
        self.name.eq_ignore_ascii_case(typed) || self.qualified.eq_ignore_ascii_case(typed)
    }

    /// Whether either form of its address holds the lowercase `needle`.
    fn contains(&self, needle: &str) -> bool {
        [&self.name, &self.qualified]
            .into_iter()
            .any(|address| address.to_lowercase().contains(needle))
    }
}

/// The project at `project`, on an attached host. Its address and outbox
/// stay usable while the connection is interrupted.
pub(crate) fn project_at(mailbox: &Mailbox, project: ThreadId) -> Option<IdeaProject> {
    project_in(mailbox, &mailbox.project_names(), project)
}

fn project_in(mailbox: &Mailbox, names: &ProjectNames, project: ThreadId) -> Option<IdeaProject> {
    mailbox.host_of(project.host)?;
    let alias = mailbox.host_name(project.host);
    let held = mailbox.chat(project.host)?.project(project.message)?;
    Some(IdeaProject {
        thread: project,
        name: names.address(&held.name, &alias),
        qualified: names::qualified(&held.name, &alias),
        runtime: held.config.runtime,
        mode: held.config.mode,
    })
}

/// Every project an idea can go to. Of roots with the same address, only
/// the newest; a project chosen for the idea knows its exact id.
fn projects(mailbox: &Mailbox) -> Vec<IdeaProject> {
    let names = mailbox.project_names();
    mailbox
        .projects()
        .into_iter()
        .filter_map(|(project, _)| project_in(mailbox, &names, project))
        .collect()
}

/// Whether the user retired the project, which takes no more ideas.
fn retired(mailbox: &Mailbox, project: ThreadId) -> bool {
    mailbox
        .chat(project.host)
        .is_some_and(|chat| chat.is_retired(project.message))
}

/// The project chosen for the idea, while the `to:` line still names it.
fn chosen(idea: &IdeaDraft) -> Option<ThreadId> {
    ThreadId::from_address(&Address::parse(idea.address.as_deref()?)?)
}

/// The project the `to:` line names: the one chosen for it while the line
/// still names it, or else the project of that name. A bare name two hosts
/// share names neither.
pub(crate) fn resolved(mailbox: &Mailbox) -> Option<IdeaProject> {
    let idea = mailbox.idea();
    let typed = idea.recipient.trim();
    if let Some(project) = chosen(idea).and_then(|project| project_at(mailbox, project))
        && project.answers(typed)
        && !retired(mailbox, project.thread)
    {
        return Some(project);
    }
    projects(mailbox)
        .into_iter()
        .find(|project| project.answers(typed))
}

/// Whether nothing is being written: no words and no line written on.
fn is_empty(idea: &IdeaDraft) -> bool {
    idea.text.is_empty()
        && idea.recipient.is_empty()
        && idea.runtime.is_none()
        && idea.mode.is_none()
}

/// How the `in:` line says a mode: `one` for the project's standing agent,
/// `new` for a fresh agent in a fresh workset.
fn mode_word(mode: ProjectMode) -> &'static str {
    match mode {
        ProjectMode::One => "one",
        ProjectMode::PerIdea => "new",
    }
}

/// The mode an `in:` line names, or why it names none.
fn parse_mode_word(text: &str) -> Result<ProjectMode, String> {
    let text = text.trim().to_lowercase();
    ProjectMode::ALL
        .into_iter()
        .find(|mode| mode_word(*mode) == text)
        .ok_or_else(|| format!("in: `{text}` is neither one nor new"))
}

/// An idea as the echo names it: its first written line, cut short.
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(60)
        .collect()
}

/// Changes the idea being written.
fn edit(mut mailbox: Signal<Mailbox>, change: impl FnOnce(&mut IdeaDraft)) {
    let mut idea = mailbox.peek().idea().clone();
    change(&mut idea);
    mailbox.write().set_idea(idea);
}

/// What the idea goes on to do once its project is chosen.
#[derive(Clone, Copy)]
enum Intent {
    Address,
    Send,
}

/// `write idea`: the idea's screen, addressed from where the user is. Over
/// the idea it chooses the project.
pub(crate) fn write(frame: Frame, mailbox: Signal<Mailbox>, wanted: Wanted) {
    if frame.here() == Some(address()) {
        return choose_project(frame, mailbox, wanted, Intent::Address);
    }
    // The system that owns the screen in view says its project: a thread's
    // own, or the work's thread's for a transcript.
    let here = frame
        .here()
        .and_then(|here| frame.project_of(&here))
        .and_then(|project| ThreadId::from_address(&project.address));
    address_idea(mailbox, here);
    frame.open(address());
}

/// A `to:` line nobody has written names the project chosen for the idea
/// or, while the idea is empty, the project of the screen the user is on
/// (`here`), or else the last one they wrote to.
fn address_idea(mailbox: Signal<Mailbox>, here: Option<ThreadId>) {
    let project = {
        let mailbox = mailbox.peek();
        let idea = mailbox.idea();
        if !idea.recipient.is_empty() {
            return;
        }
        match chosen(idea) {
            Some(project) => project_at(&mailbox, project),
            None if idea.text.is_empty() => here
                .and_then(|here| project_at(&mailbox, here))
                .or_else(|| project_at(&mailbox, mailbox.last_project()?)),
            None => None,
        }
        .filter(|project| !retired(&mailbox, project.thread))
    };
    if let Some(project) = project {
        edit(mailbox, |idea| {
            idea.address = Some(project.thread.address().to_string());
            idea.recipient = project.name;
        });
    }
}

/// What a row of the `to:` prompt chooses: a project that exists, or one
/// to make on a host.
#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Existing(ThreadId),
    New(NewProject),
}

/// How a row to make a project is known among the answers.
const NEW_KEY: &str = "new-project:";

impl Choice {
    fn key(&self) -> String {
        match self {
            Self::Existing(project) => project.address().to_string(),
            Self::New(project) => format!("{NEW_KEY}{}/{}", project.host, project.name.as_str()),
        }
    }

    fn parse(key: &str) -> Option<Self> {
        match key.strip_prefix(NEW_KEY) {
            Some(rest) => {
                let (host, name) = rest.split_once('/')?;
                Some(Self::New(NewProject {
                    host: host.parse().ok()?,
                    name: ProjectName::parse(name).ok()?,
                }))
            }
            None => ThreadId::from_address(&Address::parse(key)?).map(Self::Existing),
        }
    }
}

/// The projects that hold what was typed on the `to:` line, the one it
/// names first, then the project it goes to now. When none does, a typed
/// name is offered as a new project on each host it could be on: the one
/// it names, or else the host of the project the idea goes to now.
fn project_choices(mailbox: &Mailbox, line: &str, default: Option<&IdeaProject>) -> Vec<Answer> {
    let line = rho_agent_types::one_line(line);
    let needle = line.trim().to_lowercase();
    let mut rows: Vec<_> = projects(mailbox)
        .into_iter()
        .filter(|project| {
            default
                .is_none_or(|default| !project.qualified.eq_ignore_ascii_case(&default.qualified))
        })
        .chain(default.cloned())
        .filter(|project| project.contains(&needle))
        .collect();
    rows.sort_by(|a, b| {
        let key = |project: &IdeaProject| {
            (
                !project.answers(line.trim()),
                default.is_none_or(|default| default.thread != project.thread),
            )
        };
        (key(a), &a.name).cmp(&(key(b), &b.name))
    });
    let rows: Vec<Answer> = rows
        .into_iter()
        .map(|project| {
            let marks = match needle.is_empty() {
                true => Vec::new(),
                false => project
                    .name
                    .to_lowercase()
                    .find(&needle)
                    .map(|at| at..at + needle.len())
                    .into_iter()
                    .collect(),
            };
            Answer {
                key: Choice::Existing(project.thread).key(),
                text: project.name,
                marks,
                word: "project".into(),
                ..Default::default()
            }
        })
        .collect();
    if needle.is_empty() || !rows.is_empty() {
        return rows;
    }
    let (name, requested_host) = names::split(line.trim());
    let Ok(name) = ProjectName::parse(name) else {
        return rows;
    };
    let host_hint =
        requested_host.or_else(|| default.and_then(|project| names::split(&project.qualified).1));
    let mut new: Vec<Answer> = mailbox
        .hosts()
        .into_iter()
        .filter(|(host, alias)| {
            mailbox.host_of(*host).is_some()
                && host_hint.is_none_or(|hint| alias.eq_ignore_ascii_case(hint))
        })
        .map(|(host, _)| {
            let project = NewProject {
                host,
                name: name.clone(),
            };
            Answer {
                text: new_project_address(mailbox, &project),
                key: Choice::New(project).key(),
                shape: Shape::Led(NEW_PROJECT.name.into()),
                ..Default::default()
            }
        })
        .collect();
    new.sort_by(|a, b| a.text.cmp(&b.text));
    new
}

/// `to:`: the project the idea goes to, from those that exist, or one to
/// make.
fn choose_project(frame: Frame, mailbox: Signal<Mailbox>, wanted: Wanted, intent: Intent) {
    let (default, recipient) = {
        let mailbox = mailbox.peek();
        (resolved(&mailbox), mailbox.idea().recipient.clone())
    };
    let line = match default {
        Some(_) => String::new(),
        None => recipient,
    };
    frame.ask(
        Prompt::new(
            "to:",
            move |line| project_choices(&mailbox.peek(), line, default.as_ref()),
            move |frame, _, answer| match answer.and_then(|answer| Choice::parse(&answer.key)) {
                Some(Choice::Existing(project)) => {
                    let project = project_at(&mailbox.peek(), project);
                    match project {
                        Some(project) => choose_to(frame, mailbox, wanted, project, intent),
                        None => frame.echo("no project chosen"),
                    }
                }
                Some(Choice::New(project)) => {
                    let created = when_created(mailbox, wanted, intent);
                    let runtime = mailbox.peek().idea().runtime.clone();
                    ask_project(mailbox, frame, project, runtime.as_deref(), Some(created));
                }
                None => frame.echo("no project chosen"),
            },
        )
        .line(line),
    );
}

/// Once the project made from the `to:` line exists, the idea goes to it,
/// and is sent when sending asked for it, unless the user has moved on:
/// to another screen, another `to:`, or another prompt.
fn when_created(mailbox: Signal<Mailbox>, wanted: Wanted, intent: Intent) -> Created {
    let before = mailbox.peek().idea().recipient.clone();
    Rc::new(move |frame, project| {
        if frame.here() != Some(address())
            || mailbox.peek().idea().recipient != before
            || frame.is_asking()
        {
            return;
        }
        let project = project_at(&mailbox.peek(), project);
        if let Some(project) = project {
            choose_to(frame, mailbox, wanted, project, intent);
        }
    })
}

fn choose_to(
    frame: Frame,
    mailbox: Signal<Mailbox>,
    wanted: Wanted,
    project: IdeaProject,
    intent: Intent,
) {
    if frame.here() != Some(address()) {
        return;
    }
    edit(mailbox, |idea| {
        idea.address = Some(project.thread.address().to_string());
        idea.recipient = project.name.clone();
    });
    let mut words = wanted.0;
    words.set(Some(Line::Words));
    if matches!(intent, Intent::Send) {
        send(frame, mailbox, wanted);
    }
}

/// `ctrl-enter`: hands the idea in view to its project's outbox, which
/// keeps it until the host has it, and clears it for the next idea.
fn send(frame: Frame, mut mailbox: Signal<Mailbox>, wanted: Wanted) {
    if frame.here() != Some(address()) {
        return;
    }
    let (idea, project) = {
        let mailbox = mailbox.peek();
        (mailbox.idea().clone(), resolved(&mailbox))
    };
    if idea.text.trim().is_empty() {
        return frame.echo("send: nothing written");
    }
    let Some(project) = project else {
        return choose_project(frame, mailbox, wanted, Intent::Send);
    };
    let runtime = match idea.runtime.as_deref() {
        Some(text) => {
            let Some(catalogue) = mailbox
                .peek()
                .runtime_catalogue(project.thread.host)
                .cloned()
            else {
                return frame.echo("the project's host is not attached");
            };
            match catalogue.label(text) {
                Ok(runtime) => Some(runtime),
                Err(reason) => return frame.echo(reason),
            }
        }
        None => None,
    };
    let mode = match idea.mode.as_deref().map(parse_mode_word).transpose() {
        Ok(mode) => mode,
        Err(reason) => return frame.echo(reason),
    };
    let echo = format!("queued for {}: {}", project.name, first_line(&idea.text));
    let (sent, delivery) = mailbox.write().send_idea(IdeaMail {
        project: project.thread,
        text: idea.text,
        runtime,
        mode,
    });
    if let Some(delivery) = delivery {
        deliver(mailbox, delivery);
    }
    frame.close();
    // The sent idea is a place now, the one just left; it becomes its
    // thread where it stands once the host has it.
    frame.remember(sent.address());
    frame.echo(echo);
}

/// Takes an idea the host refused back into the idea being written, to
/// change and send again, when no other idea is being written; `false`
/// leaves it where it was.
pub(crate) fn write_again(
    frame: Frame,
    mailbox: Signal<Mailbox>,
    wanted: Wanted,
    mail: IdeaMail,
) -> bool {
    if !is_empty(mailbox.peek().idea()) {
        frame.echo("idea: send or clear the idea being written first");
        return false;
    }
    frame.close_place(&address());
    let recipient = project_at(&mailbox.peek(), mail.project)
        .map(|project| project.name)
        .unwrap_or_default();
    edit(mailbox, |idea| {
        *idea = IdeaDraft {
            address: Some(mail.project.address().to_string()),
            recipient,
            runtime: mail.runtime.map(|runtime| runtime.label()),
            mode: mail.mode.map(|mode| mode_word(mode).to_owned()),
            text: mail.text,
        };
    });
    write(frame, mailbox, wanted);
    true
}

/// The host's runtimes that start with what was typed: the project's own
/// first, described, then the usual ones, then every other.
fn runtime_choices(
    catalogue: &RuntimeCatalogue,
    line: &str,
    first: Option<&RuntimeLabel>,
) -> Vec<Answer> {
    let needle = line.trim().to_ascii_lowercase();
    let mut choices: Vec<_> = catalogue.choices.iter().collect();
    choices.sort_by_key(|choice| (first != Some(&choice.label), !choice.usual));
    choices
        .into_iter()
        .filter(|choice| choice.label.as_str().starts_with(&needle))
        .map(|choice| Answer {
            text: choice.label.to_string(),
            // The typed words are where the label starts.
            marks: (!needle.is_empty())
                .then_some(0..needle.len())
                .into_iter()
                .collect(),
            word: match first == Some(&choice.label) {
                true => "project".into(),
                false => String::new(),
            },
            ..Default::default()
        })
        .collect()
}

/// `enter` on the `on:` line: a runtime from the host's.
fn choose_runtime(frame: Frame, mailbox: Signal<Mailbox>, wanted: Wanted) {
    let (catalogue, project) = {
        let mailbox = mailbox.peek();
        let Some(project) = resolved(&mailbox) else {
            return frame.echo("to: choose a project first");
        };
        let Some(catalogue) = mailbox.runtime_catalogue(project.thread.host).cloned() else {
            return frame.echo("the project's host is not attached");
        };
        (catalogue, project.runtime)
    };
    let choices = catalogue.clone();
    frame.ask(Prompt::new(
        "on:",
        move |line| runtime_choices(&choices, line, Some(&project)),
        move |frame, line, answer| {
            let typed = answer.map_or(line, |answer| answer.text);
            match catalogue.label(&typed) {
                Ok(runtime) => {
                    edit(mailbox, |idea| idea.runtime = Some(runtime.label()));
                    let mut wanted = wanted.0;
                    wanted.set(Some(Line::On));
                }
                Err(reason) => frame.echo(reason),
            }
        },
    ));
}

/// `enter` on the `in:` line: `one` or `new`, the project's own mode first.
fn choose_mode(frame: Frame, mailbox: Signal<Mailbox>, wanted: Wanted) {
    let Some(project) = resolved(&mailbox.peek()) else {
        return frame.echo("to: choose a project first");
    };
    frame.ask(Prompt::new(
        "in:",
        move |line| {
            let mut modes = ProjectMode::ALL;
            modes.sort_by_key(|mode| *mode != project.mode);
            modes
                .into_iter()
                .filter(|mode| mode_word(*mode).starts_with(line.trim()))
                .map(|mode| Answer {
                    text: mode_word(mode).to_owned(),
                    word: match mode {
                        ProjectMode::One => "the project's standing agent",
                        ProjectMode::PerIdea => "a fresh agent in its own workset",
                    }
                    .to_owned(),
                    ..Default::default()
                })
                .collect()
        },
        move |frame, line, answer| {
            let typed = answer.map_or(line, |answer| answer.text);
            match parse_mode_word(&typed) {
                Ok(mode) => {
                    edit(mailbox, |idea| idea.mode = Some(mode_word(mode).to_owned()));
                    let mut wanted = wanted.0;
                    wanted.set(Some(Line::In));
                }
                Err(reason) => frame.echo(reason),
            }
        },
    ));
}

/// The four editors of the idea's screen.
#[derive(Clone, Copy)]
struct Editors {
    to: TextEditor,
    mode: TextEditor,
    runtime: TextEditor,
    words: TextEditor,
}

impl Editors {
    fn of(self, line: Line) -> TextEditor {
        match line {
            Line::To => self.to,
            Line::In => self.mode,
            Line::On => self.runtime,
            Line::Words => self.words,
        }
    }
}

/// The `chat:idea` screen.
#[allow(non_snake_case)]
pub fn Idea(_: ScreenProps) -> Element {
    let frame = use_frame();
    let mailbox = use_mailbox();
    let wanted: Wanted = use_hook(|| frame.published().expect("the chat system publishes it"));
    let first = use_hook(|| mailbox.peek().idea().clone());
    let editors = Editors {
        to: use_editor(|| Options::new(first.recipient.clone(), Height::Line)),
        mode: use_editor(|| Options::new(first.mode.clone().unwrap_or_default(), Height::Line)),
        runtime: use_editor(|| {
            Options::new(first.runtime.clone().unwrap_or_default(), Height::Line)
        }),
        words: use_editor(|| Options::new(first.text.clone(), Height::Content).current_line()),
    };
    let mut line = use_signal(|| Line::Words);
    let here = use_here();
    let mut mode = here.mode;
    // What is typed is the idea's at once.
    use_effect(move || {
        let (recipient, mode, runtime, text) = (
            editors.to.text(),
            editors.mode.text(),
            editors.runtime.text(),
            editors.words.text(),
        );
        let written = |text: String| (!text.is_empty()).then_some(text);
        let idea = mailbox.peek().idea().clone();
        let typed = IdeaDraft {
            address: idea.address.clone(),
            recipient,
            runtime: written(runtime),
            mode: written(mode),
            text,
        };
        if typed != idea {
            let mut mailbox = mailbox;
            mailbox.write().set_idea(typed);
        }
    });
    // A choice made in a prompt, a refused idea taken back or a send
    // changes the idea: the lines say it.
    let idea = use_shown_memo(move || mailbox.read().idea().clone());
    use_effect(move || {
        let idea = idea();
        for (editor, text) in [
            (editors.to, idea.recipient.as_str()),
            (editors.mode, idea.mode.as_deref().unwrap_or_default()),
            (editors.runtime, idea.runtime.as_deref().unwrap_or_default()),
            (editors.words, idea.text.as_str()),
        ] {
            let mut editor = editor;
            editor.set_text(text);
        }
    });
    // The hints are the project's mode and runtime: placeholders that
    // follow the `to:` line until the user writes on a line.
    let project = use_shown_memo(move || resolved(&mailbox.read()));
    // A choice made in a prompt hands the keys to a line, typing.
    use_effect(move || {
        let Some(wanted_line) = *wanted.0.read() else {
            return;
        };
        if !here.shown() {
            return;
        }
        let mut want = wanted.0;
        want.set(None);
        line.set(wanted_line);
        mode.set(Mode::Insert);
        editors.of(wanted_line).focus();
    });
    // Out of `INS`, the keys are the words'.
    use_effect(move || {
        if mode() == Mode::Normal && *line.peek() != Line::Words {
            line.set(Line::Words);
        }
    });
    // A fresh idea opens ready to type.
    use_effect(move || {
        if here.shown()
            && *line.peek() == Line::Words
            && mailbox.peek().idea().text.is_empty()
            && *mode.peek() == Mode::Normal
        {
            mode.set(Mode::Insert);
            editors.words.focus();
        }
    });
    use_screen(move || {
        Behaviour::new()
            .keys(move |key, now| {
                let modifiers = key.modifiers();
                let (ctrl, shift) = (modifiers.ctrl(), modifiers.shift());
                match key.key() {
                    Key::Named(NamedKey::Enter) if ctrl => {
                        send(frame, mailbox, wanted);
                        return Keyed::Handled;
                    }
                    Key::Character(c) if ctrl && c.eq_ignore_ascii_case("g") => {
                        frame.close();
                        return Keyed::Handled;
                    }
                    Key::Character(c) if ctrl && c.eq_ignore_ascii_case("t") => {
                        choose_project(frame, mailbox, wanted, Intent::Address);
                        return Keyed::Handled;
                    }
                    Key::Named(NamedKey::Tab) if shift && !ctrl => {
                        let next = line.peek().next();
                        let (mut line, mut mode) = (line, mode);
                        line.set(next);
                        mode.set(Mode::Insert);
                        editors.of(next).focus();
                        return Keyed::Handled;
                    }
                    _ => {}
                }
                let at = *line.peek();
                if now == Mode::Insert {
                    if key.key() == Key::Named(NamedKey::Enter) && !shift && at != Line::Words {
                        match at {
                            Line::To => choose_project(frame, mailbox, wanted, Intent::Address),
                            Line::In => choose_mode(frame, mailbox, wanted),
                            _ => choose_runtime(frame, mailbox, wanted),
                        }
                        return Keyed::Handled;
                    }
                    let mut editor = editors.of(at);
                    return match editor.type_ahead(key) {
                        true => Keyed::Handled,
                        false => Keyed::Passed,
                    };
                }
                let mut words = editors.words;
                match words.normal_key(key) {
                    NormalKey::Handled => Keyed::Handled,
                    NormalKey::Insert => {
                        let (mut line, mut mode) = (line, mode);
                        line.set(Line::Words);
                        mode.set(Mode::Insert);
                        words.focus();
                        Keyed::Handled
                    }
                    NormalKey::Passed => Keyed::Passed,
                    NormalKey::Select => {
                        frame.ask(Prompt::select_within(move |text| {
                            let mut editor = words;
                            editor.select_within(text)
                        }));
                        Keyed::Handled
                    }
                }
            })
            .selecting(move || editors.words.extending())
    });

    let at = line();
    let typing = mode() == Mode::Insert;
    let project = project.read();
    let idea = idea.read();
    let mode_hint = project
        .as_ref()
        .filter(|_| idea.mode.is_none())
        .map(|project| mode_word(project.mode));
    let runtime_hint = project
        .as_ref()
        .filter(|_| idea.runtime.is_none())
        .map(|project| project.runtime.to_string());
    rsx! {
        div { class: "chat-idea",
            Heading { title: "idea" }
            div { class: "idea-sheet",
                div { class: "idea-line",
                    span { class: "quiet idea-label", "to:" }
                    div { class: "idea-field",
                        Editor { editor: editors.to, caret: typing && at == Line::To, class: "idea-input" }
                    }
                }
                div { class: "idea-line",
                    span { class: "quiet idea-label", "in:" }
                    div { class: "idea-field",
                        Editor { editor: editors.mode, caret: typing && at == Line::In, class: "idea-input" }
                        if let Some(hint) = mode_hint {
                            span { class: "idea-hint", "{hint}" }
                        }
                    }
                }
                div { class: "idea-line",
                    span { class: "quiet idea-label", "on:" }
                    div { class: "idea-field",
                        Editor { editor: editors.runtime, caret: typing && at == Line::On, class: "idea-input" }
                        if let Some(hint) = runtime_hint {
                            span { class: "idea-hint", "{hint}" }
                        }
                    }
                }
                div { class: "idea-words",
                    Editor { editor: editors.words, caret: at == Line::Words, class: "idea-editor" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rho_agent_hosts::{HostId, Link};
    use rho_agent_types::{
        Address as Party, ChatEvent, ChatRecord, ChatSeq, ContentPart, EndpointId, MessageId,
        ProjectConfig, ProjectId, ProjectPlace, UnixMs, Voice,
    };
    use rho_chat::stream::MailEvent;

    use super::*;

    const LAB: EndpointId = EndpointId([3; 32]);
    const BOX: EndpointId = EndpointId([4; 32]);

    fn record(seq: u64, event: ChatEvent) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(seq * 1000),
            event,
        }
    }

    fn root(seq: u64, name: &str) -> ChatRecord {
        record(
            seq,
            ChatEvent::Posted {
                parent: None,
                retry_of: None,
                thread_reply: None,
                from: Party::User,
                voice: Voice::Message,
                content: vec![ContentPart::Text { text: name.into() }],
            },
        )
    }

    fn project(seq: u64, root: u64, mode: ProjectMode) -> ChatRecord {
        record(
            seq,
            ChatEvent::Project {
                project: ProjectId(MessageId(ChatSeq(root))),
                config: ProjectConfig {
                    place: ProjectPlace::parse("/tmp/reef").unwrap(),
                    mode,
                    runtime: RuntimeLabel::default(),
                },
            },
        )
    }

    fn at(host: EndpointId, seq: u64) -> ThreadId {
        ThreadId {
            host,
            message: MessageId(ChatSeq(seq)),
        }
    }

    /// `lab` has `reef` and `tide`, and a retired `old`; `box` has a
    /// `reef` too, in its own mode.
    fn two_hosts(dir: &std::path::Path) -> Mailbox {
        let db = rho_db::client::open(dir).unwrap();
        let (mut mailbox, _events) = Mailbox::open(db).unwrap();
        for (host, endpoint, name) in [(HostId(0), LAB, "lab"), (HostId(1), BOX, "box")] {
            mailbox.streams(host, name, None, &Link::detached());
            mailbox.heard(MailEvent::Hello {
                host,
                endpoint,
                head: ChatSeq(0),
                fresh: false,
                runtimes: rho_agent_types::RuntimeCatalogue::host(),
            });
        }
        mailbox.heard(MailEvent::Records {
            host: HostId(0),
            records: vec![
                root(1, "reef"),
                project(2, 1, ProjectMode::One),
                root(3, "tide"),
                project(4, 3, ProjectMode::One),
                root(5, "old"),
                project(6, 5, ProjectMode::One),
                record(
                    7,
                    ChatEvent::Retired {
                        project: ProjectId(MessageId(ChatSeq(5))),
                    },
                ),
            ],
        });
        mailbox.heard(MailEvent::Records {
            host: HostId(1),
            records: vec![root(1, "reef"), project(2, 1, ProjectMode::PerIdea)],
        });
        mailbox
    }

    fn texts(answers: Vec<Answer>) -> Vec<String> {
        answers.into_iter().map(|answer| answer.text).collect()
    }

    fn idea_to(mailbox: &mut Mailbox, chosen: Option<ThreadId>, recipient: &str) {
        mailbox.set_idea(IdeaDraft {
            address: chosen.map(|project| project.address().to_string()),
            recipient: recipient.into(),
            ..IdeaDraft::default()
        });
    }

    /// Only a name two hosts share shows its host; a retired project takes
    /// no ideas; the project the idea goes to now comes first among those
    /// the typed words fit, after one the words name exactly.
    #[test]
    fn the_to_line_offers_the_projects_by_the_names_the_window_shows() {
        let dir = tempfile::tempdir().unwrap();
        let mailbox = two_hosts(dir.path());
        assert_eq!(
            texts(project_choices(&mailbox, "", None)),
            ["reef@box", "reef@lab", "tide"]
        );
        let tide = project_at(&mailbox, at(LAB, 3));
        assert_eq!(
            texts(project_choices(&mailbox, "", tide.as_ref())),
            ["tide", "reef@box", "reef@lab"]
        );
        assert_eq!(
            texts(project_choices(&mailbox, "REEF@LAB", tide.as_ref())),
            ["reef@lab"]
        );
        let lab_reef = project_at(&mailbox, at(LAB, 1));
        assert_eq!(
            texts(project_choices(&mailbox, "reef", lab_reef.as_ref())),
            ["reef@lab", "reef@box"]
        );
        // A retired name is no project to go to, only one to make again.
        assert!(
            project_choices(&mailbox, "old", None)
                .iter()
                .all(|answer| answer.shape == Shape::Led(NEW_PROJECT.name.into()))
        );
        let marked = project_choices(&mailbox, "ti", None);
        assert_eq!(marked[0].marks.as_slice(), std::slice::from_ref(&(0..2)));
    }

    /// A name no project has is offered as a new project: on every host,
    /// on the host it names, or on the host of the project the idea goes
    /// to now; a name a project has offers no new one.
    #[test]
    fn a_new_name_on_the_to_line_offers_a_project_to_make() {
        let dir = tempfile::tempdir().unwrap();
        let mailbox = two_hosts(dir.path());
        let new = |line: &str, default: Option<&IdeaProject>| -> Vec<(String, Option<Choice>)> {
            project_choices(&mailbox, line, default)
                .into_iter()
                .inspect(|answer| assert_eq!(answer.shape, Shape::Led("new project".into())))
                .map(|answer| (answer.text, Choice::parse(&answer.key)))
                .collect()
        };
        let kelp = |host| {
            Some(Choice::New(NewProject {
                host,
                name: ProjectName::parse("kelp").unwrap(),
            }))
        };
        assert_eq!(
            new("kelp", None),
            [
                ("kelp@box".to_owned(), kelp(BOX)),
                ("kelp@lab".to_owned(), kelp(LAB))
            ]
        );
        assert_eq!(new("kelp@BOX", None), [("kelp@box".to_owned(), kelp(BOX))]);
        let tide = project_at(&mailbox, at(LAB, 3));
        assert_eq!(
            new("kelp", tide.as_ref()),
            [("kelp@lab".to_owned(), kelp(LAB))]
        );
        assert_eq!(new("kelp@moon", None), []);
        assert_eq!(texts(project_choices(&mailbox, "tid", None)), ["tide"]);
        assert_eq!(
            Choice::parse(&Choice::Existing(at(BOX, 1)).key()),
            Some(Choice::Existing(at(BOX, 1)))
        );
    }

    /// The `to:` line names a project by the window's name or its
    /// qualified one; a bare name two hosts share names neither, unless
    /// the project chosen for the idea is one of them; a retired one is
    /// none.
    #[test]
    fn the_to_line_names_a_project_only_when_it_names_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut mailbox = two_hosts(dir.path());
        let named = |mailbox: &Mailbox| resolved(mailbox).map(|project| project.thread);
        idea_to(&mut mailbox, None, "reef");
        assert_eq!(named(&mailbox), None, "two hosts have a reef");
        idea_to(&mut mailbox, None, "reef@box");
        assert_eq!(named(&mailbox), Some(at(BOX, 1)));
        assert_eq!(resolved(&mailbox).unwrap().mode, ProjectMode::PerIdea);
        idea_to(&mut mailbox, None, "TIDE@lab");
        assert_eq!(named(&mailbox), Some(at(LAB, 3)));
        idea_to(&mut mailbox, Some(at(LAB, 1)), "reef@lab");
        assert_eq!(named(&mailbox), Some(at(LAB, 1)));
        // The line no longer names the chosen project: the typed name
        // decides.
        idea_to(&mut mailbox, Some(at(LAB, 1)), "tide");
        assert_eq!(named(&mailbox), Some(at(LAB, 3)));
        idea_to(&mut mailbox, Some(at(LAB, 5)), "old@lab");
        assert_eq!(named(&mailbox), None, "retired");
    }

    /// Opened with nothing written, the idea goes to the project of the
    /// screen the user is on, else the last one written to; words already
    /// written keep the line empty, and a written line is never changed.
    #[test]
    fn an_unwritten_to_line_takes_the_project_from_where_the_user_is() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let dom = dioxus_native::prelude::VirtualDom::new(|| rsx! {});
        dom.in_scope(ScopeId::ROOT, || {
            let dir = tempfile::tempdir().unwrap();
            let mut mailbox = Signal::new(two_hosts(dir.path()));
            let recipient = move || mailbox.peek().idea().recipient.clone();
            address_idea(mailbox, Some(at(LAB, 3)));
            assert_eq!(recipient(), "tide");
            assert_eq!(chosen(mailbox.peek().idea()), Some(at(LAB, 3)));
            // Written on, it stays as written.
            idea_to(&mut mailbox.write(), None, "reef@box");
            address_idea(mailbox, Some(at(LAB, 3)));
            assert_eq!(recipient(), "reef@box");
            // Nothing here, the last project written to.
            let (_, _) = mailbox.write().send_idea(IdeaMail {
                project: at(BOX, 1),
                text: "sent".into(),
                runtime: None,
                mode: None,
            });
            address_idea(mailbox, None);
            assert_eq!(recipient(), "reef@box");
            // Words already written and no project chosen: none.
            mailbox.write().set_idea(IdeaDraft {
                text: "half".into(),
                ..IdeaDraft::default()
            });
            address_idea(mailbox, Some(at(LAB, 3)));
            assert_eq!(recipient(), "");
            // A retired project is not where it goes, as in rho-gui.
            mailbox.write().set_idea(IdeaDraft::default());
            address_idea(mailbox, Some(at(LAB, 5)));
            assert_eq!(recipient(), "");
        });
    }

    #[test]
    fn the_in_line_says_one_or_new() {
        assert_eq!(parse_mode_word(" New "), Ok(ProjectMode::PerIdea));
        assert_eq!(parse_mode_word("one"), Ok(ProjectMode::One));
        assert_eq!(
            parse_mode_word("many"),
            Err("in: `many` is neither one nor new".to_owned())
        );
        assert_eq!(first_line("\n  first words  \nsecond"), "first words");
        assert_eq!(first_line(&"x".repeat(80)).len(), 60);
    }
}

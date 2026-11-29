//! The project commands (`chat.Project`): make a project, rename it,
//! retire it, and set where, how and on what its agents work. Each works
//! from anywhere, on the project of the thread in view or on the one the
//! user names, and takes its new value on the line (`set project runtime
//! sol-high`) or asks for it. They ask the project's host; only its mail
//! session changes what every window shows.

use std::rc::Rc;

use dioxus_native::prelude::dioxus_vdom::ReactiveContext;
use dioxus_native::prelude::*;
use futures::StreamExt as _;
use rho_agent_types::{
    EndpointId, ProjectChange, ProjectConfig, ProjectId, ProjectMode, ProjectName, ProjectPlace,
    RuntimeCatalogue, RuntimeLabel,
};
use rho_chat::mailbox::Mailbox;
use rho_chat::protocol::{ChangeProject, CreateProject};
use rho_chat::{ThreadId, names};
use rho_dealer::Addressed as _;
use rho_gui_frame::{Answer, Command, Frame, Prompt, Spelling, Target};

pub static NEW_PROJECT: Spelling = Spelling {
    name: "new project",
    aliases: &[("create project", 9), ("add project", 8), ("project", 5)],
    argument: Some("name or name@host"),
};

pub static SET_PROJECT_PLACE: Spelling = Spelling {
    name: "set project place",
    aliases: &[
        ("works on", 8),
        ("project directory", 7),
        ("project folder", 7),
        ("repo", 4),
    ],
    argument: Some("directory"),
};

pub static SET_PROJECT_MODE: Spelling = Spelling {
    name: "set project mode",
    aliases: &[
        ("agents per idea", 7),
        ("one agent", 6),
        ("project agents", 6),
        ("mode", 6),
    ],
    argument: Some("one or per idea"),
};

pub static SET_PROJECT_RUNTIME: Spelling = Spelling {
    name: "set project runtime",
    aliases: &[
        ("project model", 8),
        ("model", 5),
        ("runtime", 5),
        ("default model", 6),
    ],
    argument: Some("runtime"),
};

pub static RENAME_PROJECT: Spelling = Spelling {
    name: "rename project",
    aliases: &[("project name", 7), ("rename", 4)],
    argument: Some("new name"),
};

pub static RETIRE_PROJECT: Spelling = Spelling {
    name: "retire project",
    aliases: &[
        ("archive project", 8),
        ("close project", 7),
        ("remove project", 6),
        ("delete project", 5),
    ],
    argument: Some("project"),
};

/// A project, by its root, and the address the window calls it by.
type Then = Rc<dyn Fn(Frame, ThreadId, String)>;
type Takes<T> = Rc<dyn Fn(Frame, T)>;
/// What follows once a project being made is in its host's log, such as
/// the idea that asked for it going to it.
pub(crate) type Created = Takes<ThreadId>;

/// The project commands, aimed at the project of the thread in view.
pub(crate) fn commands(mailbox: Signal<Mailbox>, frame: Frame) -> Vec<Command> {
    let here = {
        let mail = mailbox.peek();
        frame
            .here()
            .and_then(|address| ThreadId::from_address(&address))
            .and_then(|thread| mail.project_of(thread))
            .and_then(|project| {
                Some((
                    project,
                    mail.project_address(project)?,
                    mail.project_config(project)?,
                ))
            })
    };
    let showing = |value: fn(&ProjectConfig) -> String| match &here {
        Some((_, address, config)) => Target::Shown(format!("{address} · {}", value(config))),
        None => Target::Pick("project"),
    };
    let place = showing(|config| config.place.label().to_owned());
    let mode = showing(|config| mode_label(config.mode).to_owned());
    let runtime = showing(|config| config.runtime.to_string());
    let named = match &here {
        Some((_, address, _)) => Target::Shown(address.clone()),
        None => Target::Pick("project"),
    };
    let first = here.as_ref().map(|(_, address, _)| address.clone());
    let here = here.map(|(project, _, _)| project);
    vec![
        Command::new(&NEW_PROJECT, move |frame, _, typed| match typed {
            Some(typed) => new_project_named(mailbox, frame, &typed),
            None => ask_new_project(mailbox, frame),
        }),
        Command::new(&SET_PROJECT_PLACE, move |frame, _, typed| {
            for_project(
                mailbox,
                frame,
                here,
                Rc::new(move |frame, project, address| {
                    let accept: Takes<ProjectPlace> = Rc::new(move |frame, place| {
                        change(mailbox, frame, project, ProjectChange::Place(place), None)
                    });
                    match &typed {
                        Some(typed) => match ProjectPlace::parse(typed) {
                            Ok(place) => accept(frame, place),
                            Err(reason) => invalid(frame, &SET_PROJECT_PLACE, reason),
                        },
                        None => {
                            let current = mailbox.peek().project_config(project).map(|c| c.place);
                            ask_place(frame, &address, current.as_ref(), accept)
                        }
                    }
                }),
            )
        })
        .target(place),
        Command::new(&SET_PROJECT_MODE, move |frame, _, typed| {
            for_project(
                mailbox,
                frame,
                here,
                Rc::new(move |frame, project, address| {
                    let Some(config) = mailbox.peek().project_config(project) else {
                        return no_project(frame, &address);
                    };
                    let accept: Takes<ProjectMode> = Rc::new(move |frame, mode| {
                        change(mailbox, frame, project, ProjectChange::Mode(mode), None)
                    });
                    match &typed {
                        Some(typed) => match parse_mode(typed) {
                            Some(mode) => accept(frame, mode),
                            None => invalid(frame, &SET_PROJECT_MODE, CHOOSE_MODE),
                        },
                        None => ask_mode(frame, &SET_PROJECT_MODE, &address, config.mode, accept),
                    }
                }),
            )
        })
        .target(mode),
        Command::new(&SET_PROJECT_RUNTIME, move |frame, _, typed| {
            for_project(
                mailbox,
                frame,
                here,
                Rc::new(move |frame, project, address| {
                    let (config, catalogue) = {
                        let mail = mailbox.peek();
                        (
                            mail.project_config(project),
                            mail.runtime_catalogue(project.host).cloned(),
                        )
                    };
                    let Some(config) = config else {
                        return no_project(frame, &address);
                    };
                    let Some(catalogue) = catalogue else {
                        return host_away(frame);
                    };
                    let accept: Takes<RuntimeLabel> = Rc::new(move |frame, runtime| {
                        change(
                            mailbox,
                            frame,
                            project,
                            ProjectChange::Runtime(runtime),
                            None,
                        )
                    });
                    let current = config.runtime;
                    match &typed {
                        Some(typed) => match catalogue.label(typed.trim()) {
                            Ok(runtime) => accept(frame, runtime),
                            Err(reason) => invalid(frame, &SET_PROJECT_RUNTIME, &reason),
                        },
                        None => ask_runtime(
                            frame,
                            format!("{address} runtime ({current}):"),
                            catalogue,
                            current,
                            "current",
                            accept,
                        ),
                    }
                }),
            )
        })
        .target(runtime),
        Command::new(&RENAME_PROJECT, move |frame, _, typed| {
            for_project(
                mailbox,
                frame,
                here,
                Rc::new(move |frame, project, address| {
                    let was = address.clone();
                    let accept: Takes<String> =
                        Rc::new(move |frame, input| match ProjectName::parse(&input) {
                            Ok(name) => {
                                let done = format!("renamed: {was} → {}", name.as_str());
                                change(
                                    mailbox,
                                    frame,
                                    project,
                                    ProjectChange::Name(name),
                                    Some(done),
                                )
                            }
                            Err(reason) => invalid(frame, &RENAME_PROJECT, reason),
                        });
                    match &typed {
                        Some(typed) => accept(frame, typed.clone()),
                        None => {
                            let (name, _) = names::split(&address);
                            frame.ask(
                                Prompt::new(
                                    format!("rename {address} to:"),
                                    |_| Vec::new(),
                                    move |frame, line, _| accept(frame, line),
                                )
                                .line(name),
                            )
                        }
                    }
                }),
            )
        })
        .target(named.clone()),
        // Always asked, with the project in view first, so a project is
        // never retired by the screen alone.
        Command::new(&RETIRE_PROJECT, move |frame, _, typed| {
            let done = move |frame: Frame, input: &str| {
                let found = {
                    let mail = mailbox.peek();
                    mail.project_named(input)
                        .and_then(|project| Some((project, mail.project_address(project)?)))
                };
                match found {
                    Some((project, address)) => change(
                        mailbox,
                        frame,
                        project,
                        ProjectChange::Retire,
                        Some(format!("retired: {address}")),
                    ),
                    None => frame.echo("retire project: no such project"),
                }
            };
            if let Some(typed) = &typed {
                return done(frame, typed.trim());
            }
            let first = first.clone();
            frame.ask(Prompt::new(
                "retire project:",
                move |line| {
                    let mut rows = project_rows(&mailbox.peek(), line);
                    rows.sort_by_key(|row| first.as_ref() != Some(&row.key));
                    rows
                },
                move |frame, line, answer| done(frame, &answer.map_or(line, |answer| answer.key)),
            ));
        })
        .target(named),
    ]
}

/// Runs `then` on the project in view, or asks `project:` first when
/// the screen is in none.
fn for_project(mailbox: Signal<Mailbox>, frame: Frame, here: Option<ThreadId>, then: Then) {
    if let Some(project) = here
        && let Some(address) = mailbox.peek().project_address(project)
    {
        return then(frame, project, address);
    }
    frame.ask(Prompt::new(
        "project:",
        move |line| project_rows(&mailbox.peek(), line),
        move |frame, line, answer| {
            let input = answer.map_or(line, |answer| answer.key);
            let found = {
                let mail = mailbox.peek();
                mail.project_named(&input)
                    .and_then(|project| Some((project, mail.project_address(project)?)))
            };
            match found {
                Some((project, address)) => then(frame, project, address),
                None => frame.echo("project: no such project"),
            }
        },
    ));
}

/// Every project whose address holds what is typed, with its settings.
fn project_rows(mailbox: &Mailbox, line: &str) -> Vec<Answer> {
    let needle = line.trim().to_lowercase();
    mailbox
        .projects()
        .into_iter()
        .filter(|(_, address)| address.to_lowercase().contains(&needle))
        .map(|(project, address)| Answer {
            word: mailbox
                .project_config(project)
                .map(|config| details(&config))
                .unwrap_or_default(),
            text: address.clone(),
            key: address,
            ..Default::default()
        })
        .collect()
}

/// `on /srv/reef · one agent · sol-medium`.
fn details(config: &ProjectConfig) -> String {
    format!(
        "on {} · {} · {}",
        config.place.label(),
        mode_label(config.mode),
        config.runtime
    )
}

/// A validated project name on the host that will own it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NewProject {
    pub(crate) host: EndpointId,
    pub(crate) name: ProjectName,
}

/// What a project being made is called: its name alone while the window
/// holds one host, else with the host, which the user chose.
pub(crate) fn new_project_address(mailbox: &Mailbox, project: &NewProject) -> String {
    let name = project.name.as_str();
    match mailbox.hosts().len() {
        1 => name.to_owned(),
        _ => names::qualified(name, &mailbox.host_name(project.host)),
    }
}

/// Asks for the new project's name, offering it on each host.
fn ask_new_project(mailbox: Signal<Mailbox>, frame: Frame) {
    frame.ask(Prompt::new(
        "new project:",
        move |line| {
            let (name, alias) = names::split(line);
            let alias = alias.unwrap_or_default().to_lowercase();
            let Ok(name) = ProjectName::parse(name) else {
                return Vec::new();
            };
            let mail = mailbox.peek();
            mail.hosts()
                .into_iter()
                .filter(|(_, host)| host.to_lowercase().starts_with(&alias))
                .map(|(host, _)| {
                    let address = new_project_address(
                        &mail,
                        &NewProject {
                            host,
                            name: name.clone(),
                        },
                    );
                    Answer {
                        text: address.clone(),
                        word: String::new(),
                        key: address,
                        ..Default::default()
                    }
                })
                .collect()
        },
        move |frame, line, answer| {
            new_project_named(mailbox, frame, &answer.map_or(line, |answer| answer.key))
        },
    ));
}

/// Makes the project `input` names, `name` or `name@host`, asking where
/// it works and how.
fn new_project_named(mailbox: Signal<Mailbox>, frame: Frame, input: &str) {
    let hosts = mailbox.peek().hosts();
    let (name, alias) = names::split(input.trim());
    // With one host, the name alone says where.
    let host = match (alias, hosts.as_slice()) {
        (None, [(host, _)]) => Some(*host),
        (None, _) => return frame.echo("new project: enter name@host"),
        (Some(alias), _) => hosts
            .iter()
            .find(|(_, host)| host.eq_ignore_ascii_case(alias))
            .map(|(host, _)| *host),
    };
    let Some(host) = host else {
        return frame.echo("new project: no such host");
    };
    let name = match ProjectName::parse(name) {
        Ok(name) => name,
        Err(reason) => return invalid(frame, &NEW_PROJECT, reason),
    };
    ask_project(mailbox, frame, NewProject { host, name }, None, None);
}

/// Asks where, how and on what the new project works, then makes it. The
/// runtime offered first is `runtime` when the host offers it, such as an
/// idea's `on:` line, else the host's default; `created` follows once the
/// project is made.
pub(crate) fn ask_project(
    mailbox: Signal<Mailbox>,
    frame: Frame,
    project: NewProject,
    runtime: Option<&str>,
    created: Option<Created>,
) {
    let (address, catalogue) = {
        let mail = mailbox.peek();
        (
            new_project_address(&mail, &project),
            mail.runtime_catalogue(project.host).cloned(),
        )
    };
    let Some(catalogue) = catalogue else {
        return host_away(frame);
    };
    let written = runtime.and_then(|runtime| catalogue.label(runtime).ok());
    let description = if written.is_some() { "on:" } else { "default" };
    let Some(default) = written.or_else(|| catalogue.default_runtime().cloned()) else {
        return frame.echo("new project: the host offers no runtime");
    };
    let named = address.clone();
    ask_place(
        frame,
        &address,
        None,
        Rc::new(move |frame, place| {
            let project = project.clone();
            let catalogue = catalogue.clone();
            let default = default.clone();
            let created = created.clone();
            let title = format!("{named} runtime:");
            ask_mode(
                frame,
                &NEW_PROJECT,
                &named,
                ProjectMode::One,
                Rc::new(move |frame, mode| {
                    let project = project.clone();
                    let place = place.clone();
                    let created = created.clone();
                    ask_runtime(
                        frame,
                        title.clone(),
                        catalogue.clone(),
                        default.clone(),
                        description,
                        Rc::new(move |frame, runtime| {
                            let config = ProjectConfig {
                                place: place.clone(),
                                mode,
                                runtime,
                            };
                            create(mailbox, frame, project.clone(), config, created.clone())
                        }),
                    )
                }),
            )
        }),
    );
}

/// Asks the directory the project works on, starting from `current`.
fn ask_place(
    frame: Frame,
    address: &str,
    current: Option<&ProjectPlace>,
    accept: Takes<ProjectPlace>,
) {
    let line = current.map_or("", ProjectPlace::as_str);
    frame.ask(
        Prompt::new(
            format!("{address} works on:"),
            |_| Vec::new(),
            move |frame, line, _| match ProjectPlace::parse(&line) {
                Ok(place) => accept(frame, place),
                Err(reason) => frame.echo(reason),
            },
        )
        .line(line),
    );
}

const CHOOSE_MODE: &str = "choose one or per idea";

/// Asks how the project's agents take its ideas, `current` first.
fn ask_mode(
    frame: Frame,
    command: &'static Spelling,
    address: &str,
    current: ProjectMode,
    accept: Takes<ProjectMode>,
) {
    frame.ask(Prompt::new(
        format!("{address} agents:"),
        move |line| mode_rows(current, line),
        move |frame, line, answer| {
            let input = answer.map_or(line, |answer| answer.key);
            match ProjectMode::ALL
                .into_iter()
                .find(|mode| mode.label() == input)
            {
                Some(mode) => accept(frame, mode),
                None => invalid(frame, command, CHOOSE_MODE),
            }
        },
    ));
}

/// The modes that start with what is typed, `current` first.
fn mode_rows(current: ProjectMode, line: &str) -> Vec<Answer> {
    let mut modes = ProjectMode::ALL;
    modes.sort_by_key(|mode| *mode != current);
    modes
        .into_iter()
        .filter(|mode| mode.label().starts_with(line.trim()))
        .map(|mode| Answer {
            text: mode.label().into(),
            word: match mode {
                ProjectMode::One => "every idea goes to the same agent",
                ProjectMode::PerIdea => "each idea gets a fresh agent in its own workset",
            }
            .into(),
            key: mode.label().into(),
            ..Default::default()
        })
        .collect()
}

/// Offers the host's runtimes, `first` first, and takes only what the
/// host offers.
fn ask_runtime(
    frame: Frame,
    title: String,
    catalogue: RuntimeCatalogue,
    first: RuntimeLabel,
    description: &'static str,
    accept: Takes<RuntimeLabel>,
) {
    let choices = catalogue.clone();
    frame.ask(Prompt::new(
        title,
        move |line| runtime_rows(&choices, line, (&first, description)),
        move |frame, line, answer| {
            let input = answer.map_or(line, |answer| answer.key);
            match catalogue.label(&input) {
                Ok(runtime) => accept(frame, runtime),
                Err(reason) => frame.echo(reason),
            }
        },
    ));
}

/// The host's runtimes that start with what is typed: `first`,
/// described, then the usual ones, then every other.
fn runtime_rows(
    catalogue: &RuntimeCatalogue,
    line: &str,
    (first, description): (&RuntimeLabel, &str),
) -> Vec<Answer> {
    let needle = line.trim().to_ascii_lowercase();
    let mut choices: Vec<_> = catalogue.choices.iter().collect();
    choices.sort_by_key(|choice| (*first != choice.label, !choice.usual));
    choices
        .into_iter()
        .filter(|choice| choice.label.as_str().starts_with(&needle))
        .map(|choice| Answer {
            text: choice.label.to_string(),
            word: match *first == choice.label {
                true => description.to_owned(),
                false => String::new(),
            },
            key: choice.label.to_string(),
            ..Default::default()
        })
        .collect()
}

/// Asks the host to make the project, and says so once its log holds it;
/// then `created` follows.
fn create(
    mailbox: Signal<Mailbox>,
    frame: Frame,
    project: NewProject,
    config: ProjectConfig,
    created: Option<Created>,
) {
    let call = CreateProject {
        name: project.name,
        config,
    };
    let Some(answer) = mailbox.peek().call(project.host, call) else {
        return not_connected(mailbox, frame, project.host);
    };
    spawn(async move {
        let message = match answer.await {
            Ok(ProjectId(message)) => message,
            Err(error) => return frame.echo(format!("new project: {error:#}")),
        };
        let root = ThreadId {
            host: project.host,
            message,
        };
        // The answer and the log's record of it come in either order.
        let (watch, mut moved) = ReactiveContext::new();
        loop {
            let made = watch.reset_and_run_in(|| {
                let mail = mailbox.read();
                mail.project_config(root)?;
                mail.project_address(root)
            });
            if let Some(address) = made {
                frame.echo(format!("created project: {address}"));
                if let Some(created) = created {
                    created(frame, root);
                }
                return;
            }
            if moved.next().await.is_none() {
                return;
            }
        }
    });
}

/// Asks the project's host for `change`; the echo says `done` once the
/// host has made it, or why it would not.
fn change(
    mailbox: Signal<Mailbox>,
    frame: Frame,
    project: ThreadId,
    change: ProjectChange,
    done: Option<String>,
) {
    let call = ChangeProject {
        project: ProjectId(project.message),
        change,
    };
    let Some(answer) = mailbox.peek().call(project.host, call) else {
        return not_connected(mailbox, frame, project.host);
    };
    spawn(async move {
        match answer.await {
            Ok(()) => {
                if let Some(done) = done {
                    frame.echo(done);
                }
            }
            Err(error) => frame.echo(format!("project: {error:#}")),
        }
    });
}

fn mode_label(mode: ProjectMode) -> &'static str {
    match mode {
        ProjectMode::One => "one agent",
        ProjectMode::PerIdea => "per idea",
    }
}

/// A mode typed on the line, by its label or the start of it.
fn parse_mode(typed: &str) -> Option<ProjectMode> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    ProjectMode::ALL
        .into_iter()
        .find(|mode| mode.label().starts_with(typed))
}

/// The echo for a value on the line the command cannot take.
fn invalid(frame: Frame, command: &Spelling, reason: &str) {
    frame.echo(format!("{}: {reason}", command.name));
}

fn no_project(frame: Frame, address: &str) {
    frame.echo(format!("{address}: no such project on its host"));
}

fn host_away(frame: Frame) {
    frame.echo("the project's host is not attached");
}

fn not_connected(mailbox: Signal<Mailbox>, frame: Frame, host: EndpointId) {
    frame.echo(format!("{}: not connected", mailbox.peek().host_name(host)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_on_the_line_is_its_label_or_the_start_of_it() {
        assert_eq!(parse_mode("one"), Some(ProjectMode::One));
        assert_eq!(parse_mode(" per"), Some(ProjectMode::PerIdea));
        assert_eq!(parse_mode("p"), Some(ProjectMode::PerIdea));
        assert_eq!(parse_mode("two"), None);
        assert_eq!(parse_mode(" "), None, "nothing typed is no mode");
    }

    #[test]
    fn the_current_mode_is_offered_first() {
        let keys = |current, line| -> Vec<String> {
            mode_rows(current, line)
                .into_iter()
                .map(|row| row.key)
                .collect()
        };
        assert_eq!(keys(ProjectMode::PerIdea, ""), ["per idea", "one"]);
        assert_eq!(keys(ProjectMode::One, ""), ["one", "per idea"]);
        assert_eq!(keys(ProjectMode::One, "pe"), ["per idea"]);
    }

    /// The runtime the project is on (or the idea named) comes first,
    /// described; the usual ones next, in the host's order.
    #[test]
    fn the_first_runtime_leads_then_the_usual_ones() {
        let catalogue = RuntimeCatalogue::host();
        let unusual = catalogue
            .choices
            .iter()
            .find(|choice| !choice.usual)
            .expect("the host offers a runtime that is not usual")
            .label
            .clone();
        let rows = runtime_rows(&catalogue, "", (&unusual, "current"));
        assert_eq!(rows[0].key, unusual.to_string());
        assert_eq!(rows[0].word, "current");
        let usual: Vec<String> = catalogue
            .choices
            .iter()
            .filter(|choice| choice.usual)
            .map(|choice| choice.label.to_string())
            .collect();
        let next: Vec<String> = rows[1..=usual.len()]
            .iter()
            .map(|row| row.key.clone())
            .collect();
        assert_eq!(next, usual);
        assert!(rows[1..].iter().all(|row| row.word.is_empty()));
        assert_eq!(rows.len(), catalogue.choices.len());
        let typed = runtime_rows(&catalogue, "SOL", (&unusual, "current"));
        assert!(!typed.is_empty());
        assert!(typed.iter().all(|row| row.key.starts_with("sol")));
    }
}

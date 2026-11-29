//! Every system's command spellings, ranked together as `:` ranks them
//! (`window.Commands`): an alias means what the product says it means
//! even with every other system's words beside it. Ported with the
//! ranking from the gpui window; they guard the user's muscle memory.

use rho_gui_frame::{Spelling, rank_spellings};

fn every_spelling() -> Vec<&'static Spelling> {
    [
        rho_gui_frame::SPELLINGS,
        rho_gui_agents::SPELLINGS,
        rho_gui_chat::SPELLINGS,
        rho_gui_desk::SPELLINGS,
        rho_gui_notes::SPELLINGS,
        rho_gui_raw::SPELLINGS,
        crate::telemetry::SPELLINGS,
    ]
    .concat()
}

fn names(input: &str) -> Vec<&'static str> {
    rank_spellings(&every_spelling(), input)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

fn first(input: &str) -> (&'static str, Option<String>) {
    rank_spellings(&every_spelling(), input)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("nothing ranks for {input:?}"))
}

/// Whether every command `names` names is spelled. A case below runs
/// once all the commands it is about are here; the gpui window had them
/// all, and [`every_command_the_gpui_window_had_is_here`] lists those
/// still to come.
fn here(names: &[&str]) -> bool {
    let spellings = every_spelling();
    names
        .iter()
        .all(|name| spellings.iter().any(|spelling| spelling.name == *name))
}

/// Every command the gpui window had, by name.
const GPUI_COMMANDS: &[&str] = &[
    "compact agent",
    "reset agent cache",
    "rewind agent",
    "set agent runtime",
    "cancel agent request",
    "stop agent",
    "rewind agent to here",
    "rename thread",
    "fork thread",
    "rename project",
    "retire project",
    "set project place",
    "set project mode",
    "set project runtime",
    "new project",
    "attach host",
    "detach host",
    "list hosts",
    "open terminal",
    "new terminal",
    "open shell",
    "close shell",
    "open desktop",
    "draw on desktop",
    "back to live",
    "open transcript",
    "filter transcript",
    "open thread",
    "open page",
    "bookmark page",
    "remove bookmark",
    "switch claude account",
    "open usage",
    "new note",
    "list notes",
    "reply privately",
    "write idea",
    "write reply again",
    "write idea again",
    "pair device",
    "show secret phrase",
    "list devices",
    "revoke device",
    "upload performance report",
    "quit",
    "deal next",
    "close and deal",
    "done",
    "mute",
    "unmute",
    "snooze thread",
    "snooze note",
    "unsnooze thread",
    "unsnooze note",
    "approve push",
    "deny push",
    "undo",
    "open places",
    "open desk",
    "close screen",
    "toggle notch mask",
    "show messages",
    "set dealer focus",
    "clear dealer focus",
];

/// One name, one command: a second command of the same name would hide
/// behind the first. Names are verb and noun, never a breadcrumb or an
/// ellipsis that hides a prompt.
#[test]
fn every_name_is_its_own_and_plain() {
    let spellings = every_spelling();
    let mut seen = std::collections::HashSet::new();
    for spelling in &spellings {
        assert!(
            seen.insert(spelling.name),
            "{} is spelled twice",
            spelling.name
        );
        assert!(
            !spelling.name.contains('›') && !spelling.name.contains('…'),
            "{} is not a plain name",
            spelling.name
        );
        assert_eq!(
            spelling.name,
            spelling.name.to_lowercase(),
            "{}",
            spelling.name
        );
    }
    // Rejected in `product/agents.md`: workset lifecycle waits for its own
    // design.
    assert!(!seen.contains("finish work"), "finish work is rejected");
}

/// Every command of the gpui window is spelled here too. Most are not
/// yet: run with `--ignored` for the list.
#[test]
#[ignore = "rho-gui does not have every command the gpui window had yet"]
fn every_command_the_gpui_window_had_is_here() {
    let missing: Vec<_> = GPUI_COMMANDS.iter().filter(|name| !here(&[name])).collect();
    assert!(missing.is_empty(), "no command is called {missing:?}");
}

/// `kill` stops the agent first and cancels its request second, and
/// nothing else is killed.
#[test]
fn kill_means_stop_agent_then_cancel_agent_request() {
    if here(&["stop agent", "cancel agent request"]) {
        assert_eq!(names("kill"), ["stop agent", "cancel agent request"]);
    }
    if here(&["cancel agent request"]) {
        for word in ["abort", "interrupt"] {
            assert_eq!(first(word).0, "cancel agent request", "{word}");
        }
    }
}

/// `model` is the agent's runtime before the project's.
#[test]
fn model_means_the_agents_runtime_then_the_projects() {
    if here(&["set agent runtime", "set project runtime"]) {
        assert_eq!(
            names("model")[..2],
            ["set agent runtime", "set project runtime"]
        );
        assert_eq!(
            names("runtime")[..2],
            ["set agent runtime", "set project runtime"]
        );
    }
}

/// The argument is what follows the words that name the command.
#[test]
fn inline_arguments_reach_their_command() {
    let mut ran = 0;
    for (line, command, argument) in [
        ("model sol-medium", "set agent runtime", "sol-medium"),
        (
            "set agent runtime opus-high",
            "set agent runtime",
            "opus-high",
        ),
        (
            "set project runtime sol-high",
            "set project runtime",
            "sol-high",
        ),
        (
            "rename Fix the flaky clock",
            "rename thread",
            "Fix the flaky clock",
        ),
        ("snooze 3h", "snooze thread", "3h"),
        ("later tomorrow", "snooze thread", "tomorrow"),
        ("snooze note mon 9am", "snooze note", "mon 9am"),
        ("deny push not on main", "deny push", "not on main"),
        (
            "open https://example.com/a b",
            "open page",
            "https://example.com/a b",
        ),
        ("bookmark Slack", "bookmark page", "Slack"),
        ("rewind 2", "rewind agent", "2"),
        ("rewind agent 3", "rewind agent", "3"),
        ("attach lab=local", "attach host", "lab=local"),
        ("detach lab", "detach host", "lab"),
        ("filter whole workset", "filter transcript", "whole workset"),
        ("stop agent clock", "stop agent", "clock"),
        ("rename project apart", "rename project", "apart"),
        ("retire project tide", "retire project", "tide"),
        (
            "switch claude account work",
            "switch claude account",
            "work",
        ),
        ("focus tide", "set dealer focus", "tide"),
        ("quiet 45m", "set dealer focus", "45m"),
        ("dnd 2h", "set dealer focus", "2h"),
        (
            "set dealer focus project reef",
            "set dealer focus",
            "project reef",
        ),
    ] {
        if here(&[command]) {
            assert_eq!(first(line), (command, Some(argument.to_owned())), "{line}");
            ran += 1;
        }
    }
    assert!(ran > 0, "no case ran");
    // A command that takes nothing is never handed the rest of the line.
    if here(&["quit"]) {
        assert!(
            rank_spellings(&every_spelling(), "quit now")
                .iter()
                .all(|(name, argument)| *name != "quit" || argument.is_none())
        );
    }
}

/// Short and everyday words land on the command people mean by them, even
/// where another system's words hold the same word.
#[test]
fn everyday_words_find_what_they_mean() {
    let mut ran = 0;
    for (word, command) in [
        ("term", "open terminal"),
        ("terminal", "open terminal"),
        ("shell", "open shell"),
        ("usage", "open usage"),
        ("quota", "open usage"),
        ("undo", "undo"),
        ("undo verdict", "undo"),
        ("wake", "unsnooze thread"),
        ("clear reminder", "unsnooze note"),
        ("deny", "deny push"),
        ("messages", "show messages"),
        ("notch", "toggle notch mask"),
        ("places", "open places"),
        ("desk", "open desk"),
        ("exit", "quit"),
        ("hosts", "list hosts"),
        ("devices", "list devices"),
        ("lost laptop", "revoke device"),
        ("notes", "list notes"),
        ("url", "open page"),
        ("go", "open page"),
        ("clear cache", "reset agent cache"),
        ("compact", "compact agent"),
        ("transcript", "open transcript"),
        ("log", "open transcript"),
        ("stop request", "cancel agent request"),
        ("effort", "set agent runtime"),
        ("desktop", "open desktop"),
        ("annotate", "draw on desktop"),
        ("title", "rename thread"),
        ("idea", "write idea"),
        ("slow", "upload performance report"),
        ("account", "switch claude account"),
        ("tangent", "fork thread"),
        ("rewind agent to here", "rewind agent to here"),
        ("rewind to here", "rewind agent to here"),
        ("rewind here", "rewind agent to here"),
    ] {
        if here(&[command]) {
            assert_eq!(first(word).0, command, "{word}");
            ran += 1;
        }
    }
    assert!(ran > 0, "no case ran");
    if here(&["rewind agent to here", "rewind agent"]) {
        assert_eq!(
            names("rewind agent to here")[..2],
            ["rewind agent to here", "rewind agent"]
        );
        // `undo turn` is the agent's rewind only when said outright.
        assert_eq!(first("undo turn").0, "rewind agent");
        // `rewind` alone takes back the last turn, not to a step.
        assert_eq!(first("rewind").0, "rewind agent");
    }
}

/// `focus` sets the dealer's focus and `focus off` clears it, though one
/// begins the other.
#[test]
fn focus_sets_the_dealer_focus_and_focus_off_clears_it() {
    if here(&["set dealer focus", "clear dealer focus"]) {
        for word in ["focus", "quiet", "dnd", "do not disturb"] {
            assert_eq!(first(word), ("set dealer focus", None), "{word}");
        }
        for words in ["focus off", "unfocus", "clear dealer focus"] {
            assert_eq!(first(words), ("clear dealer focus", None), "{words}");
        }
    }
}

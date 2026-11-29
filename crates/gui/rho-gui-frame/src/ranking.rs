//! How `:` ranks the commands for a line (`window.Commands`), as rho-gui
//! always has. A line is the command's words, then, for a command that
//! takes one, its argument: `model sol-medium` runs `set agent runtime`
//! on `sol-medium` in one shot. Words that name a command outright (its
//! name, word by word or abbreviated, or one of its aliases) end where its
//! argument begins; anything less is a search for a command.

use std::cmp::Reverse;
use std::ops::Range;

use crate::command::Spelling;

/// How strongly the name itself means its command; an alias weighs less.
const NAME_WEIGHT: u8 = 10;

/// How surely the typed words mean a command, best first. A name beats an
/// alias at the same reach, but an alias said outright beats a name the
/// words only touch the middle of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    /// The whole name, or the name word by word with the argument after.
    Name,
    /// The start of the name: `set ag`.
    NamePrefix,
    /// A whole alias: `kill`.
    Alias,
    /// The start of an alias: `mod`. An alias said outright beats one
    /// begun, so `focus` is `focus`, not `focus off`.
    AliasPrefix,
    /// The starts of the name's words, in order: `ag run`.
    NameWords,
    AliasWords,
    /// Somewhere inside the name.
    InName,
    InAlias,
}

/// A command as the ranking sees it.
pub(crate) struct Ranked<'a> {
    pub spelling: &'a Spelling,
    /// It acts on the screen in view: among commands the words mean as
    /// surely, it comes first (`snooze` on a note is `snooze note`).
    pub here: bool,
    /// Its place among the commands the user ran last, most recent first.
    pub recent: Option<usize>,
}

/// A command the line picks, and the argument the line gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pick {
    pub index: usize,
    pub argument: Option<String>,
    /// The bytes of the name the command words matched; none when an
    /// alias, which is not shown, found it.
    pub marks: Vec<Range<usize>>,
}

/// The commands `input` means among `commands`, best first. Nothing typed
/// lists the commands run last, then every other command by name.
pub(crate) fn rank(commands: &[Ranked<'_>], input: &str) -> Vec<Pick> {
    let tokens: Vec<(usize, &str)> = input
        .split_whitespace()
        .map(|token| (token.as_ptr() as usize - input.as_ptr() as usize, token))
        .collect();
    if tokens.is_empty() {
        let mut all: Vec<_> = (0..commands.len()).collect();
        all.sort_by_key(|&index| {
            let command = &commands[index];
            (command.recent.unwrap_or(usize::MAX), command.spelling.name)
        });
        return all
            .into_iter()
            .map(|index| Pick {
                index,
                argument: None,
                marks: Vec::new(),
            })
            .collect();
    }
    let terms: Vec<String> = tokens
        .iter()
        .map(|(_, token)| token.to_lowercase())
        .collect();
    let mut rows: Vec<(usize, Tier, u8, usize, Option<String>, Vec<Range<usize>>)> = commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| {
            let words = Words::new(command.spelling);
            let searched =
                searched(&words, &terms).map(|(tier, weight)| (tier, weight, terms.len(), None));
            // The most words that name it outright, then its argument.
            // Abbreviated words name it less surely than whole ones, so
            // `re ca` is a search before it is `rename` on `ca`.
            let named = (command.spelling.argument.is_some() && terms.len() > 1)
                .then(|| {
                    (1..terms.len()).rev().find_map(|used| {
                        let typed = &terms[..used];
                        let (tier, weight) = match names(typed, &words.name_words) {
                            Some(true) => (Tier::Name, NAME_WEIGHT),
                            Some(false) => (Tier::NameWords, NAME_WEIGHT),
                            None => words
                                .aliases
                                .iter()
                                .filter_map(|(_, alias, weight)| {
                                    let tier = match names(typed, alias)? {
                                        true => Tier::Alias,
                                        false => Tier::AliasWords,
                                    };
                                    Some((tier, *weight))
                                })
                                .min_by_key(|(tier, weight)| (*tier, Reverse(*weight)))?,
                        };
                        let argument = input[tokens[used].0..].trim_end().to_owned();
                        Some((tier, weight, used, Some(argument)))
                    })
                })
                .flatten();
            let (tier, weight, naming, argument) =
                [searched, named].into_iter().flatten().min_by_key(
                    |(tier, weight, naming, _)| (Reverse(*naming), *tier, Reverse(*weight)),
                )?;
            let marks = match tier {
                Tier::Name | Tier::NamePrefix | Tier::NameWords | Tier::InName => {
                    rho_places::matching::name_marks(command.spelling.name, &terms[..naming])
                }
                Tier::Alias | Tier::AliasPrefix | Tier::AliasWords | Tier::InAlias => Vec::new(),
            };
            Some((index, tier, weight, naming, argument, marks))
        })
        .collect();
    // Command words first: the more of the line that names a command, the
    // surer it is.
    rows.sort_by_key(|(index, tier, weight, naming, _, _)| {
        let command = &commands[*index];
        (
            Reverse(*naming),
            *tier,
            !command.here,
            Reverse(*weight),
            command.recent.unwrap_or(usize::MAX),
            command.spelling.name,
        )
    });
    rows.into_iter()
        .map(|(index, _, _, _, argument, marks)| Pick {
            index,
            argument,
            marks,
        })
        .collect()
}

/// What `:` lists for `input` among commands spelled `spellings`, best
/// first, each with the argument the line gives it. Every system exports
/// its spellings, so one test can rank them all together without the
/// systems behind them.
pub fn rank_spellings(
    spellings: &[&'static Spelling],
    input: &str,
) -> Vec<(&'static str, Option<String>)> {
    let commands: Vec<Ranked<'_>> = spellings
        .iter()
        .map(|spelling| Ranked {
            spelling,
            here: false,
            recent: None,
        })
        .collect();
    rank(&commands, input)
        .into_iter()
        .map(|pick| (spellings[pick.index].name, pick.argument))
        .collect()
}

struct Words {
    name: String,
    name_words: Vec<String>,
    aliases: Vec<(String, Vec<String>, u8)>,
}

impl Words {
    fn new(spelling: &Spelling) -> Self {
        let name = spelling.name.to_lowercase();
        let name_words = name.split_whitespace().map(str::to_owned).collect();
        Self {
            name,
            name_words,
            aliases: spelling
                .aliases
                .iter()
                .map(|(alias, weight)| {
                    let alias = alias.to_lowercase();
                    let words = alias.split_whitespace().map(str::to_owned).collect();
                    (alias, words, *weight)
                })
                .collect(),
        }
    }
}

/// How the whole line, as a search, reaches the name or an alias.
fn searched(words: &Words, terms: &[String]) -> Option<(Tier, u8)> {
    let by_name = reach(&words.name, terms).map(|reach| {
        let tier = match reach {
            Reach::Whole => Tier::Name,
            Reach::Start => Tier::NamePrefix,
            Reach::WordStarts => Tier::NameWords,
            Reach::Inside => Tier::InName,
        };
        (tier, NAME_WEIGHT)
    });
    let by_alias = words.aliases.iter().filter_map(|(alias, _, weight)| {
        let tier = match reach(alias, terms)? {
            Reach::Whole => Tier::Alias,
            Reach::Start => Tier::AliasPrefix,
            Reach::WordStarts => Tier::AliasWords,
            Reach::Inside => Tier::InAlias,
        };
        Some((tier, *weight))
    });
    by_name
        .into_iter()
        .chain(by_alias)
        .min_by_key(|(tier, weight)| (*tier, Reverse(*weight)))
}

/// How `typed` names `words` outright, if it does: as many words, each
/// the start of its own (`set proj run` for `set project runtime`).
/// `Some(true)` when every word is whole.
fn names(typed: &[String], words: &[String]) -> Option<bool> {
    (typed.len() == words.len()
        && typed
            .iter()
            .zip(words)
            .all(|(typed, word)| word.starts_with(typed.as_str())))
    .then(|| typed == words)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Whole,
    Start,
    WordStarts,
    Inside,
}

/// How `terms` reach `text`: the whole of it, its start, the starts of its
/// words in order, or anywhere inside.
fn reach(text: &str, terms: &[String]) -> Option<Reach> {
    let joined = terms.join(" ");
    if text == joined {
        return Some(Reach::Whole);
    }
    if text.starts_with(&joined) {
        return Some(Reach::Start);
    }
    if ordered_starts(text, terms) {
        return Some(Reach::WordStarts);
    }
    terms
        .iter()
        .all(|term| text.contains(term.as_str()))
        .then_some(Reach::Inside)
}

/// Whether each term starts a word of `text`, in order.
fn ordered_starts(text: &str, terms: &[String]) -> bool {
    let mut end = 0;
    for term in terms {
        let mut from = end;
        let at = loop {
            let Some(offset) = text[from..].find(term.as_str()) else {
                return false;
            };
            let at = from + offset;
            if word_start(text, at) {
                break at;
            }
            from = at + text[at..].chars().next().map_or(1, char::len_utf8);
        };
        end = at + term.len();
    }
    true
}

fn word_start(text: &str, at: usize) -> bool {
    !text[..at]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! spelled {
        ($name:literal $(, $alias:literal = $weight:literal)* $(; $argument:literal)?) => {{
            const SPELLING: Spelling = Spelling {
                name: $name,
                aliases: &[$(($alias, $weight)),*],
                argument: spelled!(@argument $($argument)?),
            };
            &SPELLING
        }};
        (@argument) => { None };
        (@argument $argument:literal) => { Some($argument) };
    }

    /// The intents the product names (`window.Commands`), spelled the way
    /// the systems spell them; the real tables are ranked together in
    /// `rho-gui`.
    fn catalogue() -> Vec<&'static Spelling> {
        vec![
            spelled!("stop agent", "kill" = 9, "halt" = 7, "end" = 4),
            spelled!(
                "cancel agent request",
                "kill" = 6,
                "abort" = 9,
                "interrupt" = 9,
                "stop" = 5
            ),
            spelled!("set agent runtime", "model" = 9, "runtime" = 8, "switch model" = 8; "runtime"),
            spelled!("set project runtime", "model" = 5, "runtime" = 5; "runtime"),
            spelled!(
                "reset agent cache",
                "clear cache" = 9,
                "clear" = 6,
                "flush" = 7
            ),
            spelled!("open terminal", "term" = 9, "shell" = 3),
            spelled!("new terminal", "term" = 4),
            spelled!("open shell", "sh" = 8),
            spelled!("open page", "open" = 8, "url" = 9, "web" = 8, "go" = 7; "address"),
            spelled!("rename thread", "rename" = 9, "title" = 8, "subject" = 8; "subject"),
            spelled!("snooze"; "time"),
            spelled!("quit", "exit" = 9),
            spelled!("bookmark page", "bookmark" = 9; "name"),
            spelled!("remove bookmark"; "name"),
            spelled!("set project place"; "place"),
        ]
    }

    fn ranked(recent: &[&str], here: &[&str]) -> Vec<Ranked<'static>> {
        catalogue()
            .into_iter()
            .map(|spelling| Ranked {
                spelling,
                here: here.contains(&spelling.name),
                recent: recent.iter().position(|name| *name == spelling.name),
            })
            .collect()
    }

    fn names(commands: &[Ranked<'static>], input: &str) -> Vec<&'static str> {
        rank(commands, input)
            .into_iter()
            .map(|pick| commands[pick.index].spelling.name)
            .collect()
    }

    fn first(commands: &[Ranked<'static>], input: &str) -> (&'static str, Option<String>) {
        let pick = rank(commands, input).into_iter().next().expect("a command");
        (commands[pick.index].spelling.name, pick.argument)
    }

    /// Marks fall where the command words hit the name, as rho-gui drew
    /// them: never on an alias, which is not shown, nor on the argument.
    #[test]
    fn marks_fall_on_the_name_the_words_matched() {
        let commands = ranked(&[], &[]);
        let marks = |input: &str| {
            let pick = rank(&commands, input)
                .into_iter()
                .next()
                .expect("a command");
            (commands[pick.index].spelling.name, pick.marks)
        };
        assert_eq!(marks("ag run"), ("set agent runtime", vec![4..6, 10..13]));
        assert_eq!(marks("kill"), ("stop agent", vec![]));
        assert_eq!(marks("model sol-medium"), ("set agent runtime", vec![]));
        assert_eq!(
            marks("rename thread New name"),
            ("rename thread", vec![0..6, 7..13])
        );
        // The start of a word, though an alias has the word too.
        assert_eq!(marks("cach"), ("reset agent cache", vec![12..16]));
    }

    /// Nothing typed: the commands run last, most recent first, then the
    /// rest by name.
    #[test]
    fn an_empty_line_lists_the_recent_commands_first() {
        let commands = ranked(&["quit", "open shell"], &[]);
        let listed = names(&commands, "");
        assert_eq!(listed[..3], ["quit", "open shell", "bookmark page"]);
        assert_eq!(listed.len(), catalogue().len());
    }

    /// An alias weighs as the product says: `kill` stops the agent first.
    #[test]
    fn the_weightier_alias_wins() {
        let commands = ranked(&[], &[]);
        assert_eq!(
            names(&commands, "kill")[..2],
            ["stop agent", "cancel agent request"]
        );
        assert_eq!(
            names(&commands, "model")[..2],
            ["set agent runtime", "set project runtime"]
        );
        assert_eq!(first(&commands, "exit").0, "quit");
    }

    /// The name word by word, or abbreviated, names the command and leaves
    /// the rest as its argument; a command that takes none never gets one.
    #[test]
    fn the_words_after_the_name_are_the_argument() {
        let commands = ranked(&[], &[]);
        for (line, command, argument) in [
            ("model sol-medium", "set agent runtime", "sol-medium"),
            (
                "set agent runtime opus-high",
                "set agent runtime",
                "opus-high",
            ),
            ("set proj run sol-high", "set project runtime", "sol-high"),
            ("rename Fix the  clock ", "rename thread", "Fix the  clock"),
            (
                "open https://example.com/a b",
                "open page",
                "https://example.com/a b",
            ),
        ] {
            assert_eq!(
                first(&commands, line),
                (command, Some(argument.to_owned())),
                "{line}"
            );
        }
        assert!(rank(&commands, "quit now").iter().all(|pick| {
            commands[pick.index].spelling.name != "quit" || pick.argument.is_none()
        }));
    }

    /// The more of the line names a command the surer it is; a prefix of
    /// a name beats words merely inside it.
    #[test]
    fn a_name_begun_beats_words_inside_one() {
        let commands = ranked(&[], &[]);
        assert_eq!(first(&commands, "ope ter").0, "open terminal");
        assert_eq!(first(&commands, "term").0, "open terminal");
        assert_eq!(first(&commands, "sh").0, "open shell");
        assert_eq!(first(&commands, "remove").0, "remove bookmark");
        // `ark` is only inside `bookmark page`.
        assert_eq!(
            names(&commands, "ark")[..2],
            ["bookmark page", "remove bookmark"]
        );
    }

    /// Among commands the words mean as surely, the one acting here comes
    /// first, then the one run most recently.
    #[test]
    fn here_then_recent_break_ties() {
        let anywhere = ranked(&[], &[]);
        assert_eq!(first(&anywhere, "terminal").0, "new terminal");
        let here = ranked(&[], &["open terminal"]);
        assert_eq!(first(&here, "terminal").0, "open terminal");
        let recent = ranked(&["open terminal"], &[]);
        assert_eq!(first(&recent, "terminal").0, "open terminal");
    }

    /// `kill` stops the agent before it cancels a request, even when the
    /// cancel was run last: the weight is the intent.
    #[test]
    fn kill_means_stop_before_cancel() {
        let commands = ranked(&["cancel agent request"], &[]);
        assert_eq!(
            names(&commands, "kill"),
            ["stop agent", "cancel agent request"]
        );
    }

    #[test]
    fn interrupting_words_mean_cancel() {
        let commands = ranked(&[], &[]);
        for word in ["abort", "interrupt", "abo", "inter"] {
            assert_eq!(first(&commands, word).0, "cancel agent request", "{word}");
        }
    }

    /// A name begun beats an alias that is a whole word: `stop` is the
    /// agent's stop, not the alias on cancel.
    #[test]
    fn a_name_begun_beats_an_alias_said_outright() {
        let commands = ranked(&[], &[]);
        assert_eq!(
            names(&commands, "stop"),
            ["stop agent", "cancel agent request"]
        );
        assert_eq!(names(&commands, "sto")[0], "stop agent");
        assert_eq!(first(&commands, "qu").0, "quit");
        assert_eq!(first(&commands, "q").0, "quit");
    }

    #[test]
    fn model_means_the_agents_runtime_then_the_projects() {
        let commands = ranked(&[], &[]);
        assert_eq!(
            names(&commands, "model"),
            ["set agent runtime", "set project runtime"]
        );
        assert_eq!(
            names(&commands, "runtime")[..2],
            ["set agent runtime", "set project runtime"]
        );
        // The name, begun, is still the name.
        assert_eq!(
            names(&commands, "set proj"),
            ["set project place", "set project runtime"]
        );
        assert_eq!(names(&commands, "set ag")[0], "set agent runtime");
    }

    #[test]
    fn clearing_words_mean_reset_agent_cache() {
        let commands = ranked(&[], &[]);
        for word in ["clear", "flush", "clear cache", "cache"] {
            assert_eq!(first(&commands, word).0, "reset agent cache", "{word}");
        }
    }

    #[test]
    fn short_and_web_words_find_their_commands() {
        let commands = ranked(&[], &[]);
        assert_eq!(
            names(&commands, "term")[..2],
            ["open terminal", "new terminal"]
        );
        for word in ["url", "web", "go"] {
            assert_eq!(first(&commands, word).0, "open page", "{word}");
        }
        for word in ["title", "subject", "rename"] {
            assert_eq!(first(&commands, word).0, "rename thread", "{word}");
        }
    }

    /// The starts of a name's words, in order, find it before a name the
    /// words only touch inside.
    #[test]
    fn word_starts_in_order_beat_words_inside() {
        let commands = ranked(&[], &[]);
        assert_eq!(first(&commands, "ag run").0, "set agent runtime");
        assert_eq!(first(&commands, "re ca").0, "reset agent cache");
        // Abbreviated, `ren` still names `rename` before its argument when
        // nothing else fits the line.
        assert_eq!(
            first(&commands, "ren Fix clock"),
            ("rename thread", Some("Fix clock".into()))
        );
        assert!(names(&commands, "zzz").is_empty());
    }

    #[test]
    fn an_argument_follows_the_words_that_name_the_command() {
        let commands = ranked(&[], &[]);
        assert_eq!(
            names(&commands, "model sol-medium"),
            ["set agent runtime", "set project runtime"],
            "both runtimes take it, the agent's first"
        );
        assert_eq!(first(&commands, "snooze 3h"), ("snooze", Some("3h".into())));
        assert_eq!(
            names(&commands, "open https://example.com/a?b=C"),
            ["open page"],
            "only a command that takes an address takes it"
        );
        assert_eq!(
            first(&commands, "open https://example.com/a?b=C")
                .1
                .as_deref(),
            Some("https://example.com/a?b=C")
        );
        assert_eq!(
            names(&commands, "set project runtime sol-high"),
            ["set project runtime"]
        );
        assert_eq!(
            first(&commands, "bookmark Slack"),
            ("bookmark page", Some("Slack".into()))
        );
        // A word that would name a place is a value to a command that
        // takes one.
        assert_eq!(
            first(&commands, "rename clock"),
            ("rename thread", Some("clock".into()))
        );
    }

    /// Words that do not name a command outright are a search, never the
    /// start of an argument; a command that takes nothing takes nothing.
    #[test]
    fn no_argument_without_a_command_that_takes_one() {
        let commands = ranked(&[], &[]);
        assert!(names(&commands, "stop agent now").is_empty());
        assert!(names(&commands, "quit please").is_empty());
        // `set` alone names none of the `set` commands.
        assert!(
            rank(&commands, "set sol-high")
                .iter()
                .all(|pick| pick.argument.is_none())
        );
        // The whole line naming the command is no argument.
        assert_eq!(
            first(&commands, "set project runtime"),
            ("set project runtime", None)
        );
    }

    /// The more of the line that names a command, the better it fits:
    /// `remove bookmark Slack` is the removal, though `bookmark` alone
    /// would be the page's.
    #[test]
    fn the_longest_naming_wins() {
        let commands = ranked(&[], &[]);
        assert_eq!(
            first(&commands, "remove bookmark Slack"),
            ("remove bookmark", Some("Slack".into()))
        );
    }

    /// Nothing typed lists every command once: the ones run last, then
    /// the rest by name.
    #[test]
    fn nothing_typed_lists_every_command_once_the_rest_by_name() {
        let commands = ranked(&["stop agent", "quit"], &[]);
        let all = names(&commands, "  ");
        assert_eq!(all[..3], ["stop agent", "quit", "bookmark page"]);
        assert_eq!(all.len(), catalogue().len(), "each once");
        let mut rest = all[2..].to_vec();
        rest.sort();
        assert_eq!(rest, all[2..], "the rest by name");
    }

    /// Among equal reach and weight, what was run last comes first.
    #[test]
    fn recent_use_breaks_a_tie() {
        assert_eq!(
            names(&ranked(&[], &[]), "open"),
            ["open page", "open shell", "open terminal"]
        );
        assert_eq!(
            names(&ranked(&["open terminal"], &[]), "open")[..2],
            ["open terminal", "open page"]
        );
    }

    /// A whole-line command match (`rewind agent to here`) ranks strictly
    /// ahead of a shorter command prefix with a leftover argument
    /// (`rewind agent` + `to here`), while `rewind agent 3` still passes
    /// `3` as its argument.
    #[test]
    fn whole_line_command_beats_shorter_prefix_with_argument() {
        let commands: Vec<Ranked<'static>> = [
            spelled!("rewind agent", "rewind" = 9, "undo turn" = 7; "turns"),
            spelled!(
                "rewind agent to here",
                "rewind to here" = 9,
                "rewind here" = 8,
                "rewind to step" = 7
            ),
        ]
        .into_iter()
        .map(|spelling| Ranked {
            spelling,
            here: false,
            recent: None,
        })
        .collect();
        assert_eq!(
            names(&commands, "rewind agent to here"),
            ["rewind agent to here", "rewind agent"]
        );
        for line in ["rewind agent to here", "rewind to here", "rewind here"] {
            assert_eq!(
                first(&commands, line),
                ("rewind agent to here", None),
                "{line}"
            );
        }
        assert_eq!(
            first(&commands, "rewind agent 3"),
            ("rewind agent", Some("3".into()))
        );
        assert_eq!(
            names(&commands, "rewind agent"),
            ["rewind agent", "rewind agent to here"]
        );
    }
}

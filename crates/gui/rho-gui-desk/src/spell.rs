//! What the desk's commands are called (`window.Commands`), in the words
//! rho-gui spelled them.

use rho_gui_frame::Spelling;

pub(crate) static DONE: Spelling = Spelling {
    name: "done",
    aliases: &[
        ("dismiss", 7),
        ("archive", 6),
        ("read", 5),
        ("clear card", 5),
    ],
    argument: None,
};

pub(crate) static MUTE: Spelling = Spelling {
    name: "mute",
    aliases: &[("silence", 8), ("ignore", 6), ("hush", 5)],
    argument: None,
};

pub(crate) static UNMUTE: Spelling = Spelling {
    name: "unmute",
    aliases: &[("unsilence", 7), ("hear again", 5), ("listen", 4)],
    argument: None,
};

const HOW_LONG: &str = "how long: 45m, 3h, evening, tomorrow, next week or mon 9am";

pub(crate) static SNOOZE_THREAD: Spelling = Spelling {
    name: "snooze thread",
    aliases: &[
        ("snooze", 9),
        ("later", 7),
        ("defer", 7),
        ("postpone", 7),
        ("remind me", 6),
        ("sleep", 5),
    ],
    argument: Some(HOW_LONG),
};

pub(crate) static UNSNOOZE_THREAD: Spelling = Spelling {
    name: "unsnooze thread",
    aliases: &[
        ("unsnooze", 9),
        ("wake", 8),
        ("wake up", 6),
        ("back now", 5),
    ],
    argument: None,
};

pub(crate) static UNDO: Spelling = Spelling {
    name: "undo",
    aliases: &[
        ("undo verdict", 9),
        ("take back", 7),
        ("undone", 5),
        ("oops", 4),
    ],
    argument: None,
};

pub(crate) static OPEN_USAGE: Spelling = Spelling {
    name: "open usage",
    aliases: &[
        ("usage", 9),
        ("rate limit", 8),
        ("quota", 8),
        ("allowance", 7),
        ("spend", 6),
        ("cost", 6),
        ("chart", 5),
    ],
    argument: None,
};

pub(crate) static SET_DEALER_FOCUS: Spelling = Spelling {
    name: "set dealer focus",
    aliases: &[
        ("focus", 9),
        ("quiet", 9),
        ("dnd", 9),
        ("do not disturb", 8),
        ("focus on", 8),
        ("mute everything", 4),
    ],
    argument: Some("a project, quiet 45m, or off"),
};

pub(crate) static CLEAR_DEALER_FOCUS: Spelling = Spelling {
    name: "clear dealer focus",
    aliases: &[
        ("focus off", 9),
        ("unfocus", 9),
        ("focus all", 7),
        ("unquiet", 7),
    ],
    argument: None,
};

/// Every command the desk spells, for a test that ranks all systems' together.
pub static SPELLINGS: &[&Spelling] = &[
    &DONE,
    &MUTE,
    &UNMUTE,
    &SNOOZE_THREAD,
    &UNSNOOZE_THREAD,
    &UNDO,
    &OPEN_USAGE,
    &SET_DEALER_FOCUS,
    &CLEAR_DEALER_FOCUS,
];

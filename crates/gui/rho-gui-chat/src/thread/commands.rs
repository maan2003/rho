//! The thread's commands, as rho-gui spelled them (`chat.Thread`). Most run
//! what a key on the thread does: `>` and `enter`; `write reply again`
//! does what `enter` on a reply its host refused does. `fork thread` and
//! `cancel edit`, which a `🔒` entry pulled into the Draft and a refused
//! reply written again offer, have no key.

use rho_gui_frame::Spelling;

pub static QUOTE_MESSAGE: Spelling = Spelling {
    name: "quote message",
    aliases: &[("quote", 9), ("cite", 6)],
    argument: None,
};

pub static WRITE_REPLY_AGAIN: Spelling = Spelling {
    name: "write reply again",
    aliases: &[
        ("retry reply", 8),
        ("resend reply", 8),
        ("edit refused reply", 6),
    ],
    argument: None,
};

pub static SEND_MESSAGE: Spelling = Spelling {
    name: "send message",
    aliases: &[("send", 9), ("reply", 6), ("post", 6)],
    argument: None,
};

pub static FORK_THREAD: Spelling = Spelling {
    name: "fork thread",
    aliases: &[
        ("tangent", 9),
        ("new tangent", 8),
        ("branch thread", 6),
        ("fork", 7),
    ],
    argument: None,
};

/// `drop images`: the images pasted into the draft go, its words stay.
pub static DROP_IMAGES: Spelling = Spelling {
    name: "drop images",
    aliases: &[("remove images", 8), ("detach images", 7)],
    argument: None,
};

pub static CANCEL_EDIT: Spelling = Spelling {
    name: "cancel edit",
    aliases: &[("stop editing", 8), ("discard edit", 7)],
    argument: None,
};

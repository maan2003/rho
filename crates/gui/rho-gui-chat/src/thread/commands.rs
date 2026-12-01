//! The thread's commands, as rho-gui spelled them (`chat.Thread`). Most run
//! what a key on the thread does: `>` and `enter`. `fork thread`, `write
//! reply again` and `cancel edit`, which a `🔒` entry pulled into the
//! Draft offers, have no key.

use dioxus_native::prelude::*;
use rho_chat::ThreadId;
use rho_chat::mailbox::Mailbox;
use rho_gui_editor::TextEditor;
use rho_gui_frame::{Frame, Spelling};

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

/// `write reply again`: the reply its host refused goes back into the
/// draft to change and send again, unless the draft holds words of its
/// own.
pub(super) fn write_reply_again(
    frame: Frame,
    mut mailbox: Signal<Mailbox>,
    thread: ThreadId,
    mut editor: TextEditor,
) {
    if !mailbox.peek().draft(thread).text.trim().is_empty() {
        return frame.echo("reply: send or clear the draft first");
    }
    let Some(text) = mailbox.write().write_reply_again(thread) else {
        return frame.echo(format!("{}: no reply was refused", WRITE_REPLY_AGAIN.name));
    };
    editor.set_text(&text);
    editor.select(text.len(), text.len());
}

//! The thread's commands besides `reply privately`, as rho-gui spelled
//! them (`chat.Thread`). Most run what a key on the thread does: `>` and
//! `enter`. `fork thread` and `write reply again` have no key.

use dioxus_native::prelude::*;
use rho_chat::ThreadId;
use rho_chat::mailbox::Mailbox;
use rho_dealer::Addressed as _;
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

/// `fork thread` on `tangent`, a message other than the one the thread
/// opens with: the message's own thread opens, its draft quoting it.
pub(super) fn fork(frame: Frame, mut mailbox: Signal<Mailbox>, tangent: ThreadId) {
    mailbox.write().start_tangent(tangent);
    frame.open(tangent.address());
}

/// `write reply again`: the reply its host refused goes back into the
/// draft to change and send again, unless the draft holds words of its
/// own.
pub(super) fn write_reply_again(
    frame: Frame,
    mut mailbox: Signal<Mailbox>,
    thread: ThreadId,
    mut editor: TextEditor,
) {
    if !mailbox.peek().draft(thread).trim().is_empty() {
        return frame.echo("reply: send or clear the draft first");
    }
    let Some(text) = mailbox.write().write_reply_again(thread) else {
        return frame.echo(format!("{}: no reply was refused", WRITE_REPLY_AGAIN.name));
    };
    editor.set_text(&text);
    editor.select(text.len(), text.len());
}

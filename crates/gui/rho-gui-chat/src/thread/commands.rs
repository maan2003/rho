//! The thread's commands besides `reply privately`, as rho-gui spelled
//! them (`chat.Thread`). Most run what a key on the thread does: `>`,
//! `ctrl-enter`, `enter`. `fork thread` and `write reply again` have no
//! key.

use dioxus_native::prelude::*;
use rho_agent_types::AgentId;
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

pub static OPEN_UNDER_CURSOR: Spelling = Spelling {
    name: "open under cursor",
    aliases: &[("follow link", 7), ("open link", 7), ("open", 4)],
    argument: None,
};

/// What `enter` opens at the point.
pub(super) enum Opens {
    /// The private reply the point is on, written in again.
    Reply,
    /// The tangent whose line the point is on.
    Tangent(ThreadId),
    /// The link the point is on, as a page.
    Page(String),
    /// The quote the point is in, folded or unfolded: the message's key
    /// and which of its quotes.
    Quote(String, usize),
    /// An agent's earlier flashes, folded or shown: the fold line the
    /// point is on.
    Flashes(AgentId),
    /// The transcript at the step that wrote the agent's message.
    Transcript,
}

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

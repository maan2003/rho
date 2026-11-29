//! `pending-idea:<client id>`: an idea the outbox holds before its host
//! gives it a thread, to read: one queued, or one its host refused until
//! the user takes it back into the idea being written (`write idea
//! again`). Once the host has a queued idea, the place becomes its thread
//! where it stands among the places.

use dioxus_native::prelude::*;
use rho_chat::PendingIdeaId;
use rho_chat::mailbox::{Mailbox, idea_title};
use rho_chat::outbox::{Outgoing, OutgoingState};
use rho_dealer::Addressed as _;
use rho_gui_editor::{Editor, Height, NormalKey, Options, use_editor};
use rho_gui_frame::{
    Behaviour, Command, Heading, Keyed, Mode, Prompt, ScreenProps, Spelling, Target, use_frame,
    use_screen, use_shown_memo,
};

use crate::idea::{self, Wanted};
use crate::use_mailbox;

pub static WRITE_IDEA_AGAIN: Spelling = Spelling {
    name: "write idea again",
    aliases: &[
        ("retry idea", 8),
        ("resend idea", 8),
        ("edit refused idea", 6),
    ],
    argument: None,
};

/// What `Places` says of an idea the outbox holds.
pub(crate) fn status(state: &OutgoingState) -> &'static str {
    match state {
        OutgoingState::Queued => "queued",
        OutgoingState::Refused { .. } => "not sent",
    }
}

/// The place's title: where the idea waits to go, or where it was not
/// sent.
pub(crate) fn title(mailbox: &Mailbox, id: PendingIdeaId) -> Option<String> {
    let (project, outgoing) = mailbox.pending_idea(id)?;
    let project = mailbox.project_address(project).unwrap_or_default();
    Some(match outgoing.state {
        OutgoingState::Queued => format!("queued for {project}"),
        OutgoingState::Refused { .. } => format!("not sent to {project}"),
    })
}

/// Why the host refused it, while it is refused.
fn refusal(outgoing: &Outgoing) -> Option<String> {
    match &outgoing.state {
        OutgoingState::Refused { reason } => Some(rho_agent_types::one_line(reason)),
        OutgoingState::Queued => None,
    }
}

/// What the screen shows of the idea.
#[derive(Clone, PartialEq)]
struct Shown {
    title: String,
    refusal: Option<String>,
    text: String,
}

/// The `pending-idea:` screen.
#[allow(non_snake_case)]
pub fn Pending(ScreenProps { address }: ScreenProps) -> Element {
    let id =
        PendingIdeaId::from_address(&address).expect("the system opens only pending ideas here");
    let frame = use_frame();
    let mailbox = use_mailbox();
    let wanted: Wanted = use_hook(|| frame.published().expect("the chat system publishes it"));
    let shown = use_shown_memo(move || {
        let mailbox = mailbox.read();
        let (_, outgoing) = mailbox.pending_idea(id)?;
        Some(Shown {
            title: title(&mailbox, id)?,
            refusal: refusal(outgoing),
            text: rho_agent_types::content_text(&outgoing.content),
        })
    });
    let editor = use_editor(|| {
        let text = shown
            .peek()
            .as_ref()
            .map(|shown| shown.text.clone())
            .unwrap_or_default();
        Options::new(text, Height::Fill).read_only()
    });
    use_screen(move || {
        Behaviour::new()
            .keys(move |key, now| {
                if now == Mode::Insert {
                    return Keyed::Passed;
                }
                let mut editor = editor;
                match editor.normal_key(key) {
                    NormalKey::Handled => Keyed::Handled,
                    NormalKey::Insert | NormalKey::Passed => Keyed::Passed,
                    NormalKey::Select => {
                        frame.ask(Prompt::select_within(move |text| {
                            let mut editor = editor;
                            editor.select_within(text)
                        }));
                        Keyed::Handled
                    }
                }
            })
            .commands(move || commands(mailbox, wanted, id))
            .selecting(move || editor.extending())
    });
    let shown = shown.read();
    let Some(shown) = shown.as_ref() else {
        return rsx! {
            div { class: "chat-thread",
                div { class: "top-left", span { class: "quiet", "no such idea" } }
            }
        };
    };
    rsx! {
        div { class: "chat-pending",
            Heading { title: shown.title.clone(),
                if let Some(refusal) = &shown.refusal {
                    span { class: "marker attention", "{refusal}" }
                }
            }
            div { class: "idea-sheet",
                div { class: "idea-words",
                    Editor { editor, caret: true, class: "idea-editor pending-editor" }
                }
            }
        }
    }
}

/// A refused idea goes back into the idea being written, to change and
/// send again.
fn commands(mailbox: Signal<Mailbox>, wanted: Wanted, id: PendingIdeaId) -> Vec<Command> {
    let Some(refused) = mailbox.peek().refused_idea(id) else {
        return Vec::new();
    };
    vec![
        Command::new(&WRITE_IDEA_AGAIN, move |frame, _, _| {
            let Some(mail) = mailbox.peek().refused_idea(id) else {
                return;
            };
            if idea::write_again(frame, mailbox, wanted, mail) {
                let mut mailbox = mailbox;
                if mailbox.write().withdraw_refused_idea(id) {
                    frame.close_place(&id.address());
                }
            }
        })
        .target(Target::Shown(idea_title(&refused.text)))
        .here(),
    ]
}

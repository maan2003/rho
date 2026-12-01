//! A paste goes to the node whose request for the clipboard it answers: a custom widget awaiting
//! it, focused or not, or the focused text input that asked. A paste that answers a request no
//! node waits on any longer goes nowhere, and one that answers no request goes to the focus.

use std::cell::RefCell;
use std::rc::Rc;

use blitz_dom::Widget;
use blitz_test_harness::Harness;
use blitz_traits::events::{self, BlitzPasteEvent, UiEvent};
use blitz_traits::shell::ClipboardRequest;

struct Pasted {
    awaits: Option<ClipboardRequest>,
    pastes: Rc<RefCell<Vec<String>>>,
}

impl Widget for Pasted {
    fn handle_event(&mut self, event: &UiEvent) {
        if let UiEvent::Paste(paste) = event {
            self.pastes
                .borrow_mut()
                .push(paste.text().unwrap_or_default().to_owned());
            self.awaits = None;
        }
    }

    fn awaits_paste(&self) -> Option<ClipboardRequest> {
        self.awaits
    }
}

fn paste(text: &str, request: Option<ClipboardRequest>) -> UiEvent {
    UiEvent::Paste(BlitzPasteEvent {
        content: Some(events::Pasted::Text(text.into())),
        request,
    })
}

/// A page whose focus is on a text input, beside a widget awaiting `awaits`: hands it
/// `pastes` and returns what the widget and the input took.
fn paste_beside_widget(
    awaits: Option<ClipboardRequest>,
    pastes: impl IntoIterator<Item = UiEvent>,
) -> (Vec<String>, String) {
    let mut harness = Harness::from_html(
        r#"<html><body>
            <input autofocus>
            <canvas id="widget" width="50" height="50"></canvas>
        </body></html>"#,
    );
    let input = harness.focused().unwrap();
    let taken = Rc::new(RefCell::new(Vec::new()));
    let widget = harness.node("#widget");
    harness.base_mut().mutate().set_custom_widget(
        widget,
        Box::new(Pasted {
            awaits,
            pastes: taken.clone(),
        }),
    );
    harness.pump();
    for event in pastes {
        harness.dispatch(event);
    }
    let typed = harness
        .base()
        .get_node(input)
        .unwrap()
        .element_data()
        .unwrap()
        .text_input_data()
        .unwrap()
        .editor
        .text()
        .to_string();
    (taken.take(), typed)
}

#[test]
fn a_paste_that_answers_no_request_goes_to_the_focus() {
    let request = ClipboardRequest::next();
    assert_eq!(
        paste_beside_widget(Some(request), [paste("one", None)]),
        (vec![], "one".to_owned())
    );
}

#[test]
fn a_widget_awaiting_a_request_takes_the_paste_that_answers_it_from_the_focus() {
    let request = ClipboardRequest::next();
    assert_eq!(
        paste_beside_widget(
            Some(request),
            [paste("one", Some(request)), paste("two", None)]
        ),
        (vec!["one".to_owned()], "two".to_owned())
    );
}

#[test]
fn a_paste_answering_a_request_no_one_waits_on_goes_nowhere() {
    // The widget waits on one request; a paste answers another, as one a widget gave up on
    // would. Neither the widget nor the focused input takes it.
    let (awaited, other) = (ClipboardRequest::next(), ClipboardRequest::next());
    assert_eq!(
        paste_beside_widget(Some(awaited), [paste("stale", Some(other))]),
        (vec![], String::new())
    );
}

/// A shell that answers each request for the clipboard with a new request, and keeps them.
#[derive(Default)]
struct Requests(std::sync::Mutex<Vec<ClipboardRequest>>);

impl blitz_traits::shell::ShellProvider for Requests {
    fn request_clipboard(
        &self,
    ) -> Result<ClipboardRequest, blitz_traits::shell::ClipboardError> {
        let request = ClipboardRequest::next();
        self.0.lock().unwrap().push(request);
        Ok(request)
    }
}

#[test]
fn the_focused_input_takes_the_paste_that_answers_its_own_ctrl_v() {
    use blitz_test_harness::key_event;
    use blitz_traits::events::KeyState;
    use keyboard_types::{Key, Modifiers};

    #[cfg(target_os = "macos")]
    const ACTION: Modifiers = Modifiers::META;
    #[cfg(not(target_os = "macos"))]
    const ACTION: Modifiers = Modifiers::CONTROL;

    let mut harness = Harness::from_html("<html><body><input autofocus></body></html>");
    let input = harness.focused().unwrap();
    let requests = std::sync::Arc::new(Requests::default());
    harness.base_mut().set_shell_provider(requests.clone());
    harness.dispatch(UiEvent::KeyDown(key_event(
        Key::Character("v".into()),
        KeyState::Pressed,
        ACTION,
    )));
    let asked = requests.0.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "ctrl-v asks the shell");
    harness.dispatch(paste("mine", Some(asked[0])));
    // Answered once: the same request again goes nowhere.
    harness.dispatch(paste("again", Some(asked[0])));
    let text = harness
        .base()
        .get_node(input)
        .unwrap()
        .element_data()
        .unwrap()
        .text_input_data()
        .unwrap()
        .editor
        .text()
        .to_string();
    assert_eq!(text, "mine");
}

#[test]
fn an_answer_with_no_text_ends_the_inputs_request_and_types_nothing() {
    use blitz_test_harness::key_event;
    use blitz_traits::events::KeyState;
    use keyboard_types::{Key, Modifiers};

    #[cfg(target_os = "macos")]
    const ACTION: Modifiers = Modifiers::META;
    #[cfg(not(target_os = "macos"))]
    const ACTION: Modifiers = Modifiers::CONTROL;

    let mut harness =
        Harness::from_html(r#"<html><body><input autofocus value="kept"></body></html>"#);
    let input = harness.focused().unwrap();
    let requests = std::sync::Arc::new(Requests::default());
    harness.base_mut().set_shell_provider(requests.clone());
    harness.dispatch(UiEvent::KeyDown(key_event(
        Key::Character("v".into()),
        KeyState::Pressed,
        ACTION,
    )));
    let asked = requests.0.lock().unwrap().clone();
    // The shell could not read the clipboard: the request is answered, with no text.
    let events = harness.dispatch_recorded([UiEvent::Paste(BlitzPasteEvent {
        content: None,
        request: Some(asked[0]),
    })]);
    assert!(events.is_empty(), "{events:?}");
    // A late answer to the same request goes nowhere.
    harness.dispatch(paste("late", Some(asked[0])));
    let text = harness
        .base()
        .get_node(input)
        .unwrap()
        .element_data()
        .unwrap()
        .text_input_data()
        .unwrap()
        .editor
        .text()
        .to_string();
    assert_eq!(text, "kept");
}

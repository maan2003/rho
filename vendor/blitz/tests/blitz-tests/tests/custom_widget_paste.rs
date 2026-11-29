//! A paste goes to the focused node, unless a custom widget asked for the clipboard without the
//! focus: then that widget takes it.

use std::cell::RefCell;
use std::rc::Rc;

use blitz_dom::Widget;
use blitz_test_harness::Harness;
use blitz_traits::events::UiEvent;

struct Pasted {
    awaits: bool,
    pastes: Rc<RefCell<Vec<String>>>,
}

impl Widget for Pasted {
    fn handle_event(&mut self, event: &UiEvent) {
        if let UiEvent::Paste(text) = event {
            self.pastes.borrow_mut().push(text.clone());
            self.awaits = false;
        }
    }

    fn awaits_paste(&self) -> bool {
        self.awaits
    }
}

/// Pastes twice into a page whose focus is on a text input, beside a widget that awaits a
/// paste (or not); returns what the widget and the input took.
fn paste_twice(awaits: bool) -> (Vec<String>, String) {
    let mut harness = Harness::from_html(
        r#"<html><body>
            <input autofocus>
            <canvas id="widget" width="50" height="50"></canvas>
        </body></html>"#,
    );
    let input = harness.focused().unwrap();
    let pastes = Rc::new(RefCell::new(Vec::new()));
    let widget = harness.node("#widget");
    harness.base_mut().mutate().set_custom_widget(
        widget,
        Box::new(Pasted {
            awaits,
            pastes: pastes.clone(),
        }),
    );
    harness.pump();
    harness.dispatch(UiEvent::Paste("one".into()));
    harness.dispatch(UiEvent::Paste("two".into()));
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
    (pastes.take(), typed)
}

#[test]
fn a_paste_goes_to_the_focused_node() {
    assert_eq!(paste_twice(false), (vec![], "onetwo".to_owned()));
}

#[test]
fn a_widget_awaiting_a_paste_takes_the_next_one_from_the_focus() {
    assert_eq!(
        paste_twice(true),
        (vec!["one".to_owned()], "two".to_owned())
    );
}

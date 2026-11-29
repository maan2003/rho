//! A wheel over a custom widget reaches the widget, and scrolls the page too unless the widget
//! takes the wheel itself.

use std::cell::Cell;
use std::rc::Rc;

use blitz_dom::Widget;
use blitz_test_harness::Harness;
use blitz_traits::events::UiEvent;

struct Wheeled {
    takes: bool,
    wheels: Rc<Cell<usize>>,
}

impl Widget for Wheeled {
    fn handle_event(&mut self, event: &UiEvent) {
        if matches!(event, UiEvent::Wheel(_)) {
            self.wheels.set(self.wheels.get() + 1);
        }
    }

    fn takes_wheel(&self) -> bool {
        self.takes
    }
}

/// Rolls the wheel once over a widget on a tall page, returning how many wheel events the
/// widget saw and how far the page scrolled.
fn wheel_over_widget(takes: bool) -> (usize, f64) {
    let mut harness = Harness::from_html(
        r#"<html><body style="margin:0; height:3000px">
            <canvas id="widget" width="200" height="200" style="display:block"></canvas>
        </body></html>"#,
    );
    let wheels = Rc::new(Cell::new(0));
    let widget = harness.node("#widget");
    harness.base_mut().mutate().set_custom_widget(
        widget,
        Box::new(Wheeled {
            takes,
            wheels: wheels.clone(),
        }),
    );
    harness.pump();
    harness.wheel_at(100.0, 100.0, 0.0, -50.0);
    (wheels.get(), harness.base().viewport_scroll().y)
}

#[test]
fn a_widget_that_does_not_take_the_wheel_lets_the_page_scroll() {
    assert_eq!(wheel_over_widget(false), (1, 50.0));
}

#[test]
fn a_widget_that_takes_the_wheel_keeps_the_page_still() {
    assert_eq!(wheel_over_widget(true), (1, 0.0));
}

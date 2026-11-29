//! rho's column snap (`--rho-column-snap`): a strip of columns the wheel leaves near columns'
//! edges settles on them once the wheel is still; one left further away stays.

use std::time::{Duration, Instant};

use blitz_test_harness::Harness;
use blitz_traits::events::BlitzWheelPhase::{self, Ended, Moved, Started};
use blitz_traits::events::BlitzWheelSource::{self, Finger, Momentum, Wheel};

/// A page taller than the window holding a strip of 200px columns 20px apart, two to its
/// 420px box, 100px high, holding 5 columns of 20px lines: the strip scrolls sideways
/// from 0 to 3 × 220 = 660, resting on columns' edges at 0, 220, 440 and 660, and snaps
/// within a quarter of 220, 55px, of them.
fn page() -> Harness {
    page_with("--rho-column-snap: 0.25")
}

fn page_with(snap: &str) -> Harness {
    let lines = "<div style='height: 20px'></div>".repeat(25);
    Harness::from_html(&format!(
        r#"<html><body style="margin:0; height:3000px">
            <div id="strip" style="width:420px; height:100px; column-width:200px; column-gap:20px;
                 overflow-x:auto; overflow-y:hidden; {snap}">{lines}</div>
        </body></html>"#
    ))
}

fn strip_x(harness: &Harness) -> f64 {
    let strip = harness.node("#strip");
    harness.base().get_node(strip).unwrap().scroll_offset().x
}

/// Frames for longer than the wheel's quiet time and the settling after it.
fn wait(harness: &mut Harness) {
    let end = Instant::now() + Duration::from_millis(400);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
        harness.pump();
    }
}

/// Sends `steps` over the strip as `(dx, phase, source)`, sideways.
fn gesture(harness: &mut Harness, steps: &[(f64, BlitzWheelPhase, BlitzWheelSource)]) {
    for &(dx, phase, source) in steps {
        harness.wheel_gesture_at(100.0, 50.0, dx, 0.0, phase, source);
    }
}

/// Where the strip rests after a swipe sideways by `by` (the fingers lift with no momentum).
fn rest_after_swipe(by: f64) -> (f64, f64) {
    let mut harness = page();
    gesture(
        &mut harness,
        &[
            (0.0, Started, Finger),
            (-by, Moved, Finger),
            (0.0, Ended, Finger),
        ],
    );
    let left = strip_x(&harness);
    wait(&mut harness);
    (left, strip_x(&harness))
}

#[test]
fn a_strip_left_near_a_columns_edge_settles_on_it() {
    // Just inside the 55px on each side of the edge at 220.
    assert_eq!(rest_after_swipe(270.0), (270.0, 220.0));
    assert_eq!(rest_after_swipe(170.0), (170.0, 220.0));
}

#[test]
fn a_strip_left_further_from_an_edge_stays() {
    // Just outside the 55px on each side of the edge at 220.
    assert_eq!(rest_after_swipe(280.0), (280.0, 280.0));
    assert_eq!(rest_after_swipe(160.0), (160.0, 160.0));
}

#[test]
fn the_first_and_last_columns_edges_are_edges_too() {
    assert_eq!(rest_after_swipe(40.0), (40.0, 0.0));
    // Short of the end, 660, where the last column's end meets the box's.
    assert_eq!(rest_after_swipe(615.0), (615.0, 660.0));
}

#[test]
fn a_gesture_still_moving_is_not_fought() {
    let mut harness = page();
    gesture(
        &mut harness,
        &[(0.0, Started, Finger), (-270.0, Moved, Finger)],
    );
    wait(&mut harness);
    assert_eq!(strip_x(&harness), 270.0);
    // The fingers lift, and momentum follows before the strip settles.
    gesture(
        &mut harness,
        &[(0.0, Ended, Finger), (0.0, Started, Momentum)],
    );
    wait(&mut harness);
    assert_eq!(strip_x(&harness), 270.0);
    // Momentum carries it on to 450, and ends: it settles on 440.
    gesture(
        &mut harness,
        &[(-180.0, Moved, Momentum), (0.0, Ended, Momentum)],
    );
    assert_eq!(strip_x(&harness), 450.0);
    wait(&mut harness);
    assert_eq!(strip_x(&harness), 440.0);
}

#[test]
fn a_wheel_event_that_moves_nothing_does_not_stop_the_settling() {
    // As the compositor may send after a gesture ends, while the strip settles.
    let mut harness = page();
    gesture(
        &mut harness,
        &[
            (0.0, Started, Finger),
            (-270.0, Moved, Finger),
            (0.0, Ended, Finger),
        ],
    );
    // Frames until the strip has begun to settle.
    let give_up = Instant::now() + Duration::from_secs(2);
    while strip_x(&harness) == 270.0 && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(2));
        harness.pump();
    }
    let x = strip_x(&harness);
    assert!(220.0 < x && x < 270.0, "settling at {x}");
    gesture(&mut harness, &[(0.0, Ended, Finger)]);
    wait(&mut harness);
    assert_eq!(strip_x(&harness), 220.0);
}

#[test]
fn a_mouse_wheel_settles_once_its_notches_stop() {
    let mut harness = page();
    for _ in 0..3 {
        gesture(&mut harness, &[(-60.0, Moved, Wheel)]);
    }
    assert_eq!(strip_x(&harness), 180.0);
    wait(&mut harness);
    assert_eq!(strip_x(&harness), 220.0);
}

#[test]
fn scrolling_the_page_does_not_settle_a_strip() {
    // The strip is put at 270 without the wheel; the page's wheel over it leaves it there.
    let mut harness = page();
    let strip = harness.node("#strip");
    harness
        .base_mut()
        .scroll_to(strip, 270.0, 0.0, blitz_dom::ScrollBehavior::Instant);
    harness.pump();
    for _ in 0..2 {
        harness.wheel_gesture_at(100.0, 50.0, 0.0, -30.0, Moved, Wheel);
    }
    wait(&mut harness);
    assert_eq!(strip_x(&harness), 270.0);
    assert_eq!(harness.base().viewport_scroll().y, 60.0);
}

#[test]
fn without_the_property_a_strip_stays_where_it_is_left() {
    let mut harness = page_with("");
    gesture(
        &mut harness,
        &[
            (0.0, Started, Finger),
            (-270.0, Moved, Finger),
            (0.0, Ended, Finger),
        ],
    );
    wait(&mut harness);
    assert_eq!(strip_x(&harness), 270.0);
}

#[test]
fn a_strip_waiting_to_settle_draws_no_frames_until_its_time() {
    // The fingers lift with no momentum: the strip settles 120 ms later. Until then
    // nothing it shows changes, so the document asks no frames and says when to wake;
    // then the settling animates, and the strip no longer waits.
    let mut harness = page();
    let lifted = Instant::now();
    gesture(
        &mut harness,
        &[
            (0.0, Started, Finger),
            (-200.0, Moved, Finger),
            (0.0, Ended, Finger),
        ],
    );
    harness.pump();
    assert!(!harness.base().is_animating());
    let wakes = harness.base().wakes_at().expect("it waits to settle");
    let after = wakes - lifted;
    assert!(
        after >= Duration::from_millis(120) && after < Duration::from_millis(170),
        "{after:?}"
    );
    std::thread::sleep(wakes.saturating_duration_since(Instant::now()));
    harness.pump();
    let doc = harness.base();
    assert!(doc.is_animating(), "settling");
    assert!(
        doc.wakes_at().is_none_or(|at| at > wakes),
        "{:?}",
        doc.wakes_at()
    );
}

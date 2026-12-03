//! The window's thread against islands that never end.

use std::time::{Duration, Instant};

use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, BlitzWheelDelta, BlitzWheelEvent, MouseEventButton,
    MouseEventButtons, PointerCoords, UiEvent,
};
use blitz_traits::shell::{ColorScheme, Viewport};
use futures::channel::mpsc::TryRecvError;
use rho_gui_content::island::{
    ISLAND_TIME_LIMIT, IslandFrame, IslandUpdate, IslandUpdates, TALK_BURST, TargetAction,
    TargetRect, spawn_island,
};
use rho_gui_content::{Images, IslandLook, MockBlock, MockCause};

fn start(source: &str) -> (rho_gui_content::island::IslandControl, IslandUpdates) {
    spawn_island(
        MockBlock {
            source: source.to_owned(),
            images: Default::default(),
        },
        Viewport::new(600, 800, 1.0, ColorScheme::Light),
        IslandLook::new(
            blitz_dom::FontContext::default(),
            "Rho Font",
            400,
            ":root { --reading-surface: #222; --reading-text: #aaa; --editor-text: 15.5px; --row: 24px; }",
        ),
        Images::default(),
    )
}

/// Runs the "window" on this thread in 5 ms ticks until `done` says so or
/// `limit` passes, and returns what arrived and the longest tick.
fn window_until(
    updates: &mut IslandUpdates,
    limit: Duration,
    mut done: impl FnMut(&IslandUpdate) -> bool,
) -> (Option<IslandUpdate>, Duration, Duration) {
    let started = Instant::now();
    let mut longest_tick = Duration::ZERO;
    loop {
        let tick = Instant::now();
        while let Ok(update) = updates.try_recv() {
            if done(&update) {
                return (Some(update), started.elapsed(), longest_tick);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
        longest_tick = longest_tick.max(tick.elapsed());
        if started.elapsed() > limit {
            return (None, started.elapsed(), longest_tick);
        }
    }
}

fn is_stopped(update: &IslandUpdate) -> bool {
    matches!(update, IslandUpdate::Stopped(_))
}

#[test]
fn a_loop_calling_a_loop_is_dropped_within_the_limit_and_the_window_keeps_going() {
    // Each call of `f` stays under Boa's loop limit, and so does the outer
    // loop's count of calls: a million squared iterations, no limit hit.
    let (_control, mut updates) =
        start("function f(){ for (let i = 0; i < 999999; i++) {} } for (;;) { f() }");
    let (update, elapsed, longest_tick) =
        window_until(&mut updates, ISLAND_TIME_LIMIT * 3, is_stopped);
    let Some(IslandUpdate::Stopped(reason)) = update else {
        panic!("not stopped after {elapsed:?}");
    };
    assert!(reason.contains("busy for more than 2 s"), "{reason}");
    assert!(elapsed >= ISLAND_TIME_LIMIT, "{elapsed:?}");
    assert!(
        elapsed < ISLAND_TIME_LIMIT + Duration::from_millis(500),
        "{elapsed:?}"
    );
    assert!(longest_tick < Duration::from_millis(50), "{longest_tick:?}");
    // Nothing more comes from a dropped island.
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        matches!(updates.try_recv(), Err(TryRecvError::Closed)),
        "the channel is closed"
    );
}

/// A click handler that keeps busy for longer than the limit stops the
/// whole island, not just itself: no more frames, no more timer words,
/// and the window learns why. Its loop is no loop of loops: a limit on
/// loop iterations would cut it short well inside two seconds, silently,
/// and the island's timer would go on.
#[test]
fn a_busy_click_handler_stops_the_whole_island_timers_and_all() {
    let (control, mut updates) = start(
        r#"document.body.innerHTML = `<button id="b">busy</button>`;
          setInterval(() => rho.send("beat"), 50);
          document.getElementById("b").addEventListener("click", () => {
            const end = Date.now() + 6000;
            while (Date.now() < end) {}
            rho.send("done");
          });
        "#,
    );
    let first = next_frame(&mut updates);
    control.activate(first.generation, 0);
    let mut said_after = Vec::new();
    let (update, elapsed, _) = window_until(&mut updates, ISLAND_TIME_LIMIT * 2, |update| {
        if let IslandUpdate::Said(payload, _) = update {
            said_after.push(payload.as_str().to_owned());
        }
        is_stopped(update)
    });
    let Some(IslandUpdate::Stopped(reason)) = update else {
        panic!("not stopped after {elapsed:?}");
    };
    assert_eq!(reason, "mock stopped: busy for more than 2 s");
    assert!(elapsed >= ISLAND_TIME_LIMIT, "{elapsed:?}");
    assert!(
        !said_after.iter().any(|said| said == r#""done""#),
        "the handler ran to its end: {said_after:?}"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        matches!(updates.try_recv(), Err(TryRecvError::Closed)),
        "its timer goes on"
    );
}

/// A script that keeps every object it makes stops at the heap limit, long
/// before the watchdog would stop the island, and the island lives on.
#[test]
fn a_script_that_hoards_objects_stops_at_the_heap_limit() {
    let (_control, mut updates) = start(
        "document.body.innerHTML = '<p id=p>before</p>'; const kept = []; \
         function more() { for (let i = 0; i < 1000; i++) kept.push({ i }) } \
         for (;;) { more() }",
    );
    let (update, elapsed, _) = window_until(&mut updates, ISLAND_TIME_LIMIT * 3, |_| true);
    assert!(
        matches!(update, Some(IslandUpdate::Frame(_))),
        "stopped instead after {elapsed:?}"
    );
    assert!(elapsed < ISLAND_TIME_LIMIT, "{elapsed:?}");
}

#[test]
fn a_timer_that_spins_later_drops_the_island_too() {
    let (_control, mut updates) = start(
        "setTimeout(() => { let n = 0; for (;;) { (() => { for (let i = 0; i < 999999; i++) {} })(); n++ } }, 10)",
    );
    let (update, elapsed, _) = window_until(&mut updates, ISLAND_TIME_LIMIT * 3, is_stopped);
    assert!(update.is_some(), "not stopped after {elapsed:?}");
}

/// The next frame; what the island said meanwhile is passed over.
fn next_frame(updates: &mut IslandUpdates) -> IslandFrame {
    let not_said = |update: &IslandUpdate| !matches!(update, IslandUpdate::Said(..));
    match window_until(updates, Duration::from_secs(10), not_said).0 {
        Some(IslandUpdate::Frame(frame)) => frame,
        Some(IslandUpdate::Stopped(reason)) => panic!("{reason}"),
        Some(IslandUpdate::Said(..)) => unreachable!("passed over"),
        None => panic!("no frame"),
    }
}

#[test]
fn a_live_island_draws_frames_and_takes_picked_targets() {
    let (control, mut updates) = start(
        r#"
          export default function App() {
            const [n, setN] = useState(1);
            return (
              <>
                <div role="button">as wide as the island</div>
                {Array.from({ length: n }, (_, i) => (
                  <button onClick={() => setN(n + 1)}>b{i}</button>
                ))}
              </>
            );
          }
        "#,
    );
    let first = next_frame(&mut updates);
    assert_eq!(first.targets.len(), 2);
    // The whole 600 px: the look takes the body margin away.
    assert_eq!(first.targets[0].rect.width, 600.0);
    assert!(first.height > 0.0);
    assert!(!first.scene.commands.is_empty());

    control.activate(first.generation, 1);
    let second = next_frame(&mut updates);
    assert_eq!(second.targets.len(), 3);

    // A pick naming an old frame's targets is ignored.
    control.activate(first.generation, 1);
    let third = next_frame(&mut updates);
    assert_eq!(third.targets.len(), 3);

    // A wider element lays the island out again at its new width; the
    // width is in device px, so at scale 2 the same 1200 px is 600 CSS px.
    control.resize(1200, None, 1.0);
    assert_eq!(next_frame(&mut updates).targets[0].rect.width, 1200.0);
    control.resize(1200, None, 2.0);
    assert_eq!(next_frame(&mut updates).targets[0].rect.width, 600.0);
}

#[test]
fn an_island_whose_element_loses_the_focus_holds_none_inside() {
    let (control, mut updates) = start(
        r#"document.body.innerHTML = `<input id="field" style="display: block; height: 20px"><div id="grow"></div>`;
          document.getElementById("field").addEventListener("blur", () => {
            document.getElementById("grow").style.height = "100px";
          });
        "#,
    );
    let first = next_frame(&mut updates);
    control.activate(first.generation, 0);
    let focused = next_frame(&mut updates);
    assert_eq!(focused.height, first.height);
    control.blur();
    let blurred = next_frame(&mut updates);
    assert_eq!(blurred.height, first.height + 100.0);
}

/// A user's island from a thread: plain DOM script, tabs that hide one
/// pane and show the other, and a counter.
const TABS: &str = r#"document.body.innerHTML = `<style>
  .tabs { display: flex; gap: 8px; margin-bottom: 12px; }
  .pane { display: none; }
  .pane.on { display: block; }
  .count { font-size: 28px; margin: 8px 0; }
</style>
<div class="tabs">
  <button id="t1" class="on">Counter</button>
  <button id="t2">Before and after</button>
</div>
<div id="p1" class="pane on">
  <div class="count" id="n">0</div>
  <button id="plus">+1</button> <button id="reset">reset</button>
</div>
<div id="p2" class="pane">
  <table>
    <tr><th>j/k on a 4300-message thread</th><th>before</th><th>after</th></tr>
    <tr><td>handlers</td><td>23 ms</td><td>0.2 ms</td></tr>
  </table>
</div>`;
  let n = 0;
  const show = (on) => {
    for (const [t, p] of [["t1", "p1"], ["t2", "p2"]]) {
      document.getElementById(t).className = t === on ? "on" : "";
      document.getElementById(p).className = t === on ? "pane on" : "pane";
    }
  };
  document.getElementById("t1").addEventListener("click", () => show("t1"));
  document.getElementById("t2").addEventListener("click", () => show("t2"));
  document.getElementById("plus").addEventListener("click", () => {
    n += 1;
    document.getElementById("n").textContent = String(n);
  });"#;

/// The mouse pressed and released at the middle of `rect`.
fn click(control: &rho_gui_content::island::IslandControl, rect: TargetRect) {
    let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    let event = |buttons| BlitzPointerEvent {
        id: BlitzPointerId::MOUSE,
        is_primary: true,
        coords: PointerCoords {
            page_x: x,
            page_y: y,
            screen_x: x,
            screen_y: y,
            client_x: x,
            client_y: y,
        },
        button: MouseEventButton::Main,
        buttons,
        mods: Default::default(),
        details: Default::default(),
        element: Default::default(),
        active_pointers: Default::default(),
    };
    control.event(UiEvent::PointerDown(event(MouseEventButtons::Primary)));
    control.event(UiEvent::PointerUp(event(MouseEventButtons::None)));
}

#[test]
fn a_tab_that_hides_a_pane_takes_a_click_and_a_pick_and_the_island_lives_on() {
    let (control, mut updates) = start(TABS);
    let counter = next_frame(&mut updates);
    // Counter, Before and after, +1, reset.
    assert_eq!(counter.targets.len(), 4);

    // A click on the second tab hides the counter's pane: its buttons are
    // no targets, and the island draws on.
    click(&control, counter.targets[1].rect);
    let table = next_frame(&mut updates);
    assert_eq!(table.targets.len(), 2, "{:?}", table.targets);
    assert_ne!(table.height, counter.height);

    // Picking the first tab by its label shows the counter again.
    control.activate(table.generation, 0);
    let again = next_frame(&mut updates);
    assert_eq!(again.targets.len(), 4);
    assert_eq!(again.height, counter.height);
    assert_eq!(again.targets[2].rect, counter.targets[2].rect);
}

/// A key typed on the keyboard, as the window forwards it.
fn type_text(control: &rho_gui_content::island::IslandControl, text: &str) {
    use blitz_traits::events::{BlitzKeyEvent, KeyState};
    use keyboard_types::{Code, Key, Location, Modifiers};
    for c in text.chars() {
        control.event(UiEvent::KeyDown(BlitzKeyEvent {
            key: Key::Character(c.to_string()),
            code: Code::Unidentified,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: Some(c.to_string().into()),
        }));
    }
}

/// A field that grows the island by 10 px a character it holds, and a
/// button that grows it by 100 px a press.
const FORM: &str = r#"document.body.innerHTML = `<input id="field" style="display: block; height: 20px">
<button id="grow">grow</button><div id="by" style="height: 0px"></div><div id="len" style="height: 0px"></div>`;
  let n = 0;
  document.getElementById("grow").addEventListener("click", () => {
    n += 1;
    document.getElementById("by").style.height = (100 * n) + "px";
  });
  document.getElementById("field").addEventListener("input", (e) => {
    document.getElementById("len").style.height = (10 * e.target.value.length) + "px";
  });"#;

#[test]
fn a_clicked_button_holds_the_focus_and_a_press_runs_it_again() {
    let (control, mut updates) = start(FORM);
    let first = next_frame(&mut updates);
    assert_eq!(first.focused, None);
    assert!(!first.pressed);
    click(&control, first.targets[1].rect);
    let clicked = next_frame(&mut updates);
    assert_eq!(clicked.height, first.height + 100.0);
    assert!(clicked.pressed);
    assert_eq!(clicked.focused, Some(TargetAction::Click));

    // `enter` in `NOR` presses what holds the focus.
    control.press();
    let pressed = next_frame(&mut updates);
    assert_eq!(pressed.height, first.height + 200.0);
}

#[test]
fn a_press_with_a_field_focused_types_nothing_and_runs_nothing() {
    let (control, mut updates) = start(FORM);
    let first = next_frame(&mut updates);
    control.activate(first.generation, 0);
    let picked = next_frame(&mut updates);
    assert_eq!(picked.focused, Some(TargetAction::Focus));
    assert!(picked.pressed);
    control.press();
    type_text(&control, "ab");
    let typed = next_frame(&mut updates);
    assert!(!typed.pressed, "typing is no press");
    assert_eq!(typed.height, first.height + 20.0);
}

#[test]
fn a_field_clicked_into_takes_typing_until_it_loses_the_focus() {
    let (control, mut updates) = start(FORM);
    let first = next_frame(&mut updates);
    click(&control, first.targets[0].rect);
    let clicked = next_frame(&mut updates);
    assert_eq!(clicked.focused, Some(TargetAction::Focus));
    assert!(clicked.pressed);
    type_text(&control, "abc");
    let typed = next_frame(&mut updates);
    assert_eq!(typed.height, first.height + 30.0);
    control.blur();
    let left = next_frame(&mut updates);
    assert_eq!(left.focused, None);
}

#[test]
fn tab_in_a_field_moves_the_focus_to_the_next_control() {
    use blitz_traits::events::{BlitzKeyEvent, KeyState};
    use keyboard_types::{Code, Key, Location, Modifiers, NamedKey};
    let (control, mut updates) = start(FORM);
    let first = next_frame(&mut updates);
    click(&control, first.targets[0].rect);
    assert_eq!(next_frame(&mut updates).focused, Some(TargetAction::Focus));
    control.event(UiEvent::KeyDown(BlitzKeyEvent {
        key: Key::Named(NamedKey::Tab),
        code: Code::Tab,
        modifiers: Modifiers::empty(),
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state: KeyState::Pressed,
        text: None,
    }));
    let tabbed = next_frame(&mut updates);
    assert_eq!(tabbed.focused, Some(TargetAction::Click));
    assert!(!tabbed.pressed, "a tab is no press");
}

/// A field that holds `8`, picked by its label: the caret goes after the
/// `8`, so `backspace` and `16` leave `16`, not `168`. The island grows
/// 10 px a character the field holds once it is typed into.
#[test]
fn a_field_picked_by_its_label_types_after_what_it_holds() {
    use blitz_traits::events::{BlitzKeyEvent, KeyState};
    use keyboard_types::{Code, Key, Location, Modifiers, NamedKey};
    let (control, mut updates) = start(
        r#"document.body.innerHTML = `<input id="field" value="8" style="display: block; height: 20px"><div id="len" style="height: 0px"></div>`;
          document.getElementById("field").addEventListener("input", (e) => {
            document.getElementById("len").style.height = (10 * e.target.value.length) + "px";
          });
        "#,
    );
    let first = next_frame(&mut updates);
    control.activate(first.generation, 0);
    assert_eq!(next_frame(&mut updates).focused, Some(TargetAction::Focus));
    control.event(UiEvent::KeyDown(BlitzKeyEvent {
        key: Key::Named(NamedKey::Backspace),
        code: Code::Backspace,
        modifiers: Modifiers::empty(),
        location: Location::Standard,
        is_auto_repeating: false,
        is_composing: false,
        state: KeyState::Pressed,
        text: None,
    }));
    type_text(&control, "16");
    let typed = next_frame(&mut updates);
    assert_eq!(typed.height, first.height + 20.0, "the field holds `16`");
}

/// Everything the island said until its next frame, in order, with what
/// made it say it, and that frame.
fn said_until_frame(updates: &mut IslandUpdates) -> (Vec<(String, MockCause)>, IslandFrame) {
    let mut said = Vec::new();
    let (frame, _, _) = window_until(updates, Duration::from_secs(10), |update| match update {
        IslandUpdate::Said(payload, cause) => {
            said.push((payload.as_str().to_owned(), *cause));
            false
        }
        _ => true,
    });
    match frame {
        Some(IslandUpdate::Frame(frame)) => (said, frame),
        _ => panic!("no frame after {said:?}"),
    }
}

/// A click and a timer talk back alike, as JSON; a script that sends in a
/// loop gets the newest of its words through, a burst at once and the last
/// at the rate. What the script sends before the reader acts is its own
/// doing, counted; after, the reader's.
#[test]
fn an_island_talks_back_from_a_click_and_a_timer_alike_within_its_burst() {
    let (control, mut updates) = start(
        r#"document.body.innerHTML = `<button id="b">pick</button>`;
          for (let i = 0; i < 100; i++) rho.send({ flood: i });
          document.getElementById("b").addEventListener("click", () => rho.send({ pick: "b" }));
          setTimeout(() => rho.send("tick"), 600);
        "#,
    );
    let flood = |i: u32| (format!(r#"{{"flood":{i}}}"#), MockCause::Script { nth: i });
    let (first, _) = said_until_frame(&mut updates);
    let burst: Vec<_> = (100 - TALK_BURST - 1..99).map(flood).collect();
    assert_eq!(first, burst, "the newest burst but one, in order");
    // The newest waits for the rate, then goes on its own; the timer's
    // word goes on the frame of its job.
    let (timed, frame) = said_until_frame(&mut updates);
    assert_eq!(
        timed,
        [
            flood(99),
            (r#""tick""#.to_owned(), MockCause::Script { nth: 100 })
        ]
    );
    // The bucket holds less than a word now: the click's waits for it.
    control.activate(frame.generation, 0);
    let is_said = |update: &IslandUpdate| matches!(update, IslandUpdate::Said(..));
    let (clicked, _, _) = window_until(&mut updates, Duration::from_secs(1), is_said);
    let Some(IslandUpdate::Said(payload, cause)) = clicked else {
        panic!("the click said nothing");
    };
    assert_eq!(payload.as_str(), r#"{"pick":"b"}"#);
    assert_eq!(cause, MockCause::Reader);
}

/// Letting go of an island ends its worker at once, script engine and
/// all, even with a timer still due: nothing more comes, and the channel
/// closes as the worker and its watchdog end.
#[test]
fn an_island_let_go_of_ends_its_worker_and_its_timers() {
    let (control, mut updates) = start(
        r#"document.body.innerHTML = `<p>live</p>`;
setInterval(() => rho.send("beat"), 20);"#,
    );
    let _ = next_frame(&mut updates);
    let (beats, _) = said_until_frame(&mut updates);
    assert_eq!(beats.len(), 1, "it runs while held: {beats:?}");
    assert_eq!(beats[0].0, r#""beat""#);
    drop(control);
    let (end, elapsed, _) = window_until(&mut updates, Duration::from_secs(2), |_| false);
    assert!(end.is_none());
    assert!(
        matches!(updates.try_recv(), Err(TryRecvError::Closed)),
        "the worker is gone after {elapsed:?}"
    );
}

/// `tab` past an island's last control comes back to its first, and
/// `shift-tab` from the first to the last: focus never leaves the island.
#[test]
fn tab_cycles_inside_the_island() {
    use blitz_traits::events::{BlitzKeyEvent, KeyState};
    use keyboard_types::{Code, Key, Location, Modifiers, NamedKey};
    let tab = |modifiers| {
        UiEvent::KeyDown(BlitzKeyEvent {
            key: Key::Named(NamedKey::Tab),
            code: Code::Tab,
            modifiers,
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        })
    };
    let (control, mut updates) = start(FORM);
    let first = next_frame(&mut updates);
    // The field, then the button, the island's last control.
    click(&control, first.targets[1].rect);
    assert_eq!(next_frame(&mut updates).focused, Some(TargetAction::Click));
    control.event(tab(Modifiers::empty()));
    assert_eq!(
        next_frame(&mut updates).focused,
        Some(TargetAction::Focus),
        "back to the field"
    );
    control.event(tab(Modifiers::SHIFT));
    assert_eq!(
        next_frame(&mut updates).focused,
        Some(TargetAction::Click),
        "back to the button"
    );
}

/// The pointer moves to `(x, y)` in the island, which a wheel there scrolls
/// under, as the window sends it before any wheel.
fn hover(x: f32, y: f32) -> UiEvent {
    UiEvent::PointerMove(BlitzPointerEvent {
        id: BlitzPointerId::MOUSE,
        is_primary: true,
        coords: PointerCoords {
            page_x: x,
            page_y: y,
            screen_x: x,
            screen_y: y,
            client_x: x,
            client_y: y,
        },
        button: MouseEventButton::Main,
        buttons: MouseEventButtons::None,
        mods: Default::default(),
        details: Default::default(),
        element: Default::default(),
        active_pointers: Default::default(),
    })
}

/// A wheel at `(x, y)` in the island, `dx` and `dy` px.
fn wheel(x: f32, y: f32, dx: f64, dy: f64) -> UiEvent {
    UiEvent::Wheel(BlitzWheelEvent {
        delta: BlitzWheelDelta::Pixels(dx, dy),
        phase: Default::default(),
        source: Default::default(),
        coords: PointerCoords {
            page_x: x,
            page_y: y,
            screen_x: x,
            screen_y: y,
            client_x: x,
            client_y: y,
        },
        buttons: MouseEventButtons::None,
        mods: Default::default(),
        element: Default::default(),
    })
}

/// An island that fills a box (a canvas) is laid out in it as a page in a
/// window: `vh` is the box's height, the frame is that tall, and the wheel
/// scrolls the page down and a strip of columns sideways, inside it.
#[test]
fn an_island_that_fills_a_box_scrolls_itself() {
    let (control, mut updates) = start(
        r#"document.body.innerHTML = `
          <div style="height: 50vh"></div>
          <button id="half">at half the box</button>
          <div id="strip" style="height: 100px; overflow-x: auto; overflow-y: hidden;
              overscroll-behavior-x: contain; column-width: 280px; column-gap: 20px;
              column-fill: auto; line-height: 20px">
            ${Array.from({ length: 40 }, (_, i) => `<button style="display: block">c${i}</button>`).join("")}
          </div>
          <div style="height: 2000px"></div>`;"#,
    );
    next_frame(&mut updates);
    control.resize(600, Some(400), 1.0);
    let filled = next_frame(&mut updates);
    let half = filled.targets[0].rect;
    // 50vh of a 400 px box, not of the 800 px window it started in.
    assert_eq!(half.y, 200.0);
    // The strip's first button, in its first column; its 40 lines of 20 px
    // run on in 100 px columns past the box's right edge.
    let first = filled.targets[1].rect;
    assert!(first.x < 300.0, "{first:?}");

    control.event(hover(300.0, 50.0));
    next_frame(&mut updates);
    // A wheel's delta moves the content: negative scrolls down.
    control.event(wheel(300.0, 50.0, 0.0, -150.0));
    let down = next_frame(&mut updates);
    assert_eq!(
        down.targets[0].rect.y, 50.0,
        "the page scrolled 150 px down"
    );

    // Sideways over the strip: its columns move, the page does not.
    let strip_y = down.targets[1].rect.y + 10.0;
    control.event(hover(100.0, strip_y));
    next_frame(&mut updates);
    control.event(wheel(100.0, strip_y, -300.0, 0.0));
    let sideways = next_frame(&mut updates);
    assert_eq!(sideways.targets[0].rect.y, 50.0);
    assert_eq!(sideways.targets[1].rect.x, first.x - 300.0);
}

#[test]
fn a_smooth_scroll_moves_on_over_frames_until_it_arrives() {
    // A scroller of 40 buttons in 20 px rows; a timer asks for a smooth
    // scroll to 300 px. Nothing else happens, so only the frames the scroll
    // asks for can bring it there: several of them, each further down.
    let (_control, mut updates) = start(
        r#"document.body.innerHTML = `
          <div id="box" style="height: 200px; overflow-y: auto; line-height: 20px">
            ${Array.from({ length: 40 }, (_, i) => `<button style="display: block">b${i}</button>`).join("")}
          </div>`;
          setTimeout(() => document.getElementById("box").scrollTo({ top: 300, behavior: "smooth" }), 50);"#,
    );
    let first = next_frame(&mut updates).targets[0].rect.y;
    let mut seen = Vec::new();
    while seen.last() != Some(&(first - 300.0)) {
        let y = next_frame(&mut updates).targets[0].rect.y;
        assert!(
            seen.last().is_none_or(|&last| y <= last),
            "{seen:?} then {y}"
        );
        seen.push(y);
    }
    assert!(seen.len() > 2, "it moved in steps, not at once: {seen:?}");
}

/// A pane the window gives a new width tells the mock's window with a
/// `resize`, laid out at the new width by then; a width the pane already
/// had tells it nothing.
#[test]
fn a_resized_island_tells_its_window_once_laid_out_at_the_new_size() {
    let (control, mut updates) = start(
        r#"document.body.innerHTML = `<div id="d">wide</div>`;
          const width = () => document.getElementById("d").offsetWidth;
          rho.send(width());
          window.addEventListener("resize", () => rho.send(width()));
        "#,
    );
    let (first, _) = said_until_frame(&mut updates);
    let before: f32 = first[0].0.parse().unwrap();
    control.resize(900, Some(800), 1.0);
    let (resized, _) = said_until_frame(&mut updates);
    let after: Vec<f32> = resized
        .iter()
        .map(|(said, _)| said.parse().unwrap())
        .collect();
    assert_eq!(after, [before + 300.0], "one resize, at the new width");
    control.resize(900, Some(800), 1.0);
    let is_said = |update: &IslandUpdate| matches!(update, IslandUpdate::Said(..));
    let (again, _, _) = window_until(&mut updates, Duration::from_millis(300), is_said);
    assert!(again.is_none(), "the same size is no resize");
}

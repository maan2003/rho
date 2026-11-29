//! The window's thread against islands that never end.

use std::time::{Duration, Instant};

use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, PointerCoords, UiEvent,
};
use blitz_traits::shell::{ColorScheme, Viewport};
use futures::channel::mpsc::{TryRecvError, UnboundedReceiver};
use rho_gui_content::island::{
    ISLAND_TIME_LIMIT, IslandFrame, IslandUpdate, TargetRect, spawn_island,
};
use rho_gui_content::{HtmlBlock, IslandLook};

fn start(
    source: &str,
) -> (
    rho_gui_content::island::IslandControl,
    UnboundedReceiver<IslandUpdate>,
) {
    spawn_island(
        HtmlBlock {
            source: source.to_owned(),
        },
        Viewport::new(600, 800, 1.0, ColorScheme::Light),
        IslandLook::new(
            blitz_dom::FontContext::default(),
            "Rho Font",
            400,
            ":root { --reading-surface: #222; --reading-text: #aaa; --editor-text: 15.5px; --row: 24px; }",
        ),
    )
}

/// Runs the "window" on this thread in 5 ms ticks until `done` says so or
/// `limit` passes, and returns what arrived and the longest tick.
fn window_until(
    updates: &mut UnboundedReceiver<IslandUpdate>,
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
    let (_control, mut updates) = start(
        "<script>function f(){ for (let i = 0; i < 999999; i++) {} } for (;;) { f() }</script>",
    );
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

#[test]
fn an_infinite_loop_inside_a_called_function_ends_at_the_loop_limit() {
    // `f`'s own frame reaches the limit, whose error no frame can catch,
    // so the script ends and the island draws.
    let (_control, mut updates) =
        start("<p id=p>before</p><script>function f(){ for (;;) {} } for (;;) { f() }</script>");
    let (update, elapsed, _) = window_until(&mut updates, ISLAND_TIME_LIMIT * 3, |_| true);
    assert!(
        matches!(update, Some(IslandUpdate::Frame(_))),
        "{elapsed:?}"
    );
}

#[test]
fn a_timer_that_spins_later_drops_the_island_too() {
    let (_control, mut updates) = start(
        "<script>setTimeout(() => { let n = 0; for (;;) { (() => { for (let i = 0; i < 999999; i++) {} })(); n++ } }, 10)</script>",
    );
    let (update, elapsed, _) = window_until(&mut updates, ISLAND_TIME_LIMIT * 3, is_stopped);
    assert!(update.is_some(), "not stopped after {elapsed:?}");
}

fn next_frame(updates: &mut UnboundedReceiver<IslandUpdate>) -> IslandFrame {
    match window_until(updates, Duration::from_secs(10), |_| true).0 {
        Some(IslandUpdate::Frame(frame)) => frame,
        Some(IslandUpdate::Stopped(reason)) => panic!("{reason}"),
        None => panic!("no frame"),
    }
}

#[test]
fn a_live_island_draws_frames_and_takes_picked_targets() {
    let (control, mut updates) = start(
        r#"<div role="button">as wide as the island</div><div id="root"></div>
        <script src="preact.js"></script>
        <script>
          const { h, render } = preact;
          let n = 1;
          function App() {
            const buttons = [];
            for (let i = 0; i < n; i++) buttons.push(h("button", { onClick: () => { n++; draw(); } }, "b" + i));
            return h("div", null, buttons);
          }
          function draw() { render(h(App), document.getElementById("root")); }
          draw();
        </script>"#,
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
    control.resize(1200, 1.0);
    assert_eq!(next_frame(&mut updates).targets[0].rect.width, 1200.0);
    control.resize(1200, 2.0);
    assert_eq!(next_frame(&mut updates).targets[0].rect.width, 600.0);
}

#[test]
fn an_island_whose_element_loses_the_focus_holds_none_inside() {
    let (control, mut updates) = start(
        r#"<input id="field" style="display: block; height: 20px"><div id="grow"></div>
        <script>
          document.getElementById("field").addEventListener("blur", () => {
            document.getElementById("grow").style.height = "100px";
          });
        </script>"#,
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
const TABS: &str = r#"<style>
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
</div>
<script>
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
  });
</script>"#;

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

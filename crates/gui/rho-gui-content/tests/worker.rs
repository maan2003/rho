//! The window's thread against islands that never end.

use std::time::{Duration, Instant};

use blitz_traits::shell::{ColorScheme, Viewport};
use futures::channel::mpsc::{TryRecvError, UnboundedReceiver};
use rho_gui_content::island::{ISLAND_TIME_LIMIT, IslandFrame, IslandUpdate, spawn_island};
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

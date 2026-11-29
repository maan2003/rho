//! Text lines out of view are not drawn: a long text in a short scrollport
//! draws the lines that show, not all of them.

use anyrender::Scene;
use anyrender::recording::RenderCommand;
use blitz_paint::paint_scene;
use blitz_test_harness::Harness;

/// 200 lines of 10px text in a 100px box that clips them, its text moved up
/// by `shift` lines.
fn page(shift: u32, paragraph_style: &str) -> String {
    let lines = (0..200)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("<br>");
    format!(
        r#"<html><body style="margin:0">
        <div style="height:100px; overflow:hidden; font:10px/10px monospace">
            <p style="margin:0; margin-top:-{}px; {paragraph_style}">{lines}</p>
        </div></body></html>"#,
        shift * 10
    )
}

/// The vertical position, in device pixels, of the baseline of each glyph run
/// painted in the text's own colour, which is black.
fn drawn_baselines(html: &str) -> Vec<f64> {
    let mut harness = Harness::from_html(html);
    harness.pump();
    let mut doc = harness.base_mut();
    let mut scene = Scene::default();
    paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(run) => {
                let y = run.glyphs.first()?.y as f64;
                let [_, _, _, d, _, f] = run.transform.as_coeffs();
                Some(d * y + f)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn only_the_lines_near_the_scrollport_are_drawn() {
    let baselines = drawn_baselines(&page(0, ""));
    // The ten lines that show, and a line height's worth on each side for ink
    // past the line box, but not the other 190.
    let shown = baselines
        .iter()
        .filter(|y| (0.0..100.0).contains(*y))
        .count();
    assert_eq!(shown, 10, "{baselines:?}");
    assert!(
        baselines.len() <= 14,
        "{} lines drawn: {baselines:?}",
        baselines.len()
    );
}

#[test]
fn the_lines_drawn_follow_the_text_into_view() {
    // Lines 120 to 129 show: a culling that ignored where the text sits would
    // draw lines 0 to 9, which are far above the box.
    let baselines = drawn_baselines(&page(120, ""));
    let shown = baselines
        .iter()
        .filter(|y| (0.0..100.0).contains(*y))
        .count();
    assert_eq!(shown, 10, "{baselines:?}");
    assert!(
        baselines.len() <= 14,
        "{} lines drawn: {baselines:?}",
        baselines.len()
    );
}

#[test]
fn a_shadowed_line_is_drawn_wherever_it_is() {
    // A shadow can be offset into view from any distance, so its lines stay.
    let baselines = drawn_baselines(&page(0, "text-shadow: 0 -1000px red"));
    assert!(baselines.len() >= 200, "{} runs drawn", baselines.len());
}

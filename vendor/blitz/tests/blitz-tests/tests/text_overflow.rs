//! `text-overflow: ellipsis` cuts a line that overflows its block's end edge, and draws `…` in place
//! of what it hides.

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_paint::paint_scene;
use blitz_test_harness::Harness;

const WIDTH: u32 = 400;
const HEIGHT: u32 = 100;

/// The page painted, with `body` in a 200px wide block of 40px red text.
fn render(block_style: &str, body: &str) -> Vec<u8> {
    let html = format!(
        r#"<html><body style="margin:0; background:#fff">
        <div style="width:200px; white-space:nowrap; font-size:40px; line-height:60px;
            color:#f00; {block_style}">{body}</div>
        </body></html>"#
    );
    let mut harness = Harness::from_html(&html);
    harness.pump();
    let mut doc = harness.base_mut();
    render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| paint_scene(scene, &mut doc, 1.0, WIDTH, HEIGHT, 0, 0),
        WIDTH,
        HEIGHT,
    )
}

fn is_red(px: &[u8]) -> bool {
    px[0] > 200 && px[1] < 80 && px[2] < 80
}

fn is_blue(px: &[u8]) -> bool {
    px[2] > 200 && px[0] < 80 && px[1] < 80
}

/// The (x, y) of each red pixel.
fn red_pixels(buffer: &[u8]) -> Vec<(u32, u32)> {
    buffer
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, px)| is_red(px))
        .map(|(i, _)| (i as u32 % WIDTH, i as u32 / WIDTH))
        .collect()
}

/// Whether the line ends in an ellipsis: the last 8 columns of ink reach no higher than the bottom
/// fifth of the letters, as dots on the baseline do, where a clipped `H` shows a stem or its bar.
fn ends_in_dots(buffer: &[u8]) -> bool {
    let red = red_pixels(buffer);
    let right = red.iter().map(|&(x, _)| x).max().expect("no text painted");
    let top = red.iter().map(|&(_, y)| y).min().unwrap();
    let bottom = red.iter().map(|&(_, y)| y).max().unwrap();
    let end_top = red
        .iter()
        .filter(|&&(x, _)| x + 8 > right)
        .map(|&(_, y)| y)
        .min()
        .unwrap();
    end_top > top + (bottom - top) * 4 / 5
}

const CLIPPED: &str = "overflow:hidden; text-overflow:clip";
const ELLIPSED: &str = "overflow:hidden; text-overflow:ellipsis";
const LONG: &str = "HHHHHHHHHHHHHHHHHHHH";

#[test]
fn an_overflowing_line_ends_in_an_ellipsis_inside_the_box() {
    let ellipsed = render(ELLIPSED, LONG);
    assert!(ends_in_dots(&ellipsed));
    assert!(!ends_in_dots(&render(CLIPPED, LONG)));
    // The hidden letters are not painted past the ellipsis
    let right = red_pixels(&ellipsed).iter().map(|&(x, _)| x).max().unwrap();
    assert!(right < 200, "ink at x = {right}");
}

#[test]
fn a_line_that_fits_is_not_cut() {
    assert!(render(ELLIPSED, "HHH") == render(CLIPPED, "HHH"));
}

#[test]
fn text_as_wide_as_its_box_is_not_cut() {
    // An `auto` grid column is as wide as its widest text, which right alignment places at the
    // column's edge give or take float error, as in the desk's age column
    let html = |text_overflow: &str| {
        let cell = format!(
            "white-space:nowrap; overflow:hidden; text-overflow:{text_overflow}; color:#f00"
        );
        format!(
            r#"<html><body style="margin:0; background:#fff">
            <div style="display:grid; grid-template-columns:minmax(0, 1fr) fit-content(25%) auto;
                column-gap:24px; width:600px; font-size:16px">
            <div style="{cell}">Notes</div>
            <div style="{cell}; text-align:right">tide@gpu-box</div>
            <div style="{cell}; text-align:right">1.1h</div>
            <div style="{cell}">x</div>
            <div style="{cell}; text-align:right">rho</div>
            <div style="{cell}; text-align:right">2.3h</div>
            </div></body></html>"#
        )
    };
    let paint = |html: String| {
        let mut harness = Harness::from_html(&html);
        harness.pump();
        let mut doc = harness.base_mut();
        render_to_buffer::<VelloCpuImageRenderer, _>(
            |scene| paint_scene(scene, &mut doc, 1.0, 800, HEIGHT, 0, 0),
            800,
            HEIGHT,
        )
    };
    assert!(paint(html("ellipsis")) == paint(html("clip")));
}

#[test]
fn a_block_that_lets_its_overflow_show_is_not_cut() {
    let visible = "overflow:visible; text-overflow:ellipsis";
    assert!(render(visible, LONG) == render("overflow:visible", LONG));
}

#[test]
fn the_lines_of_an_anonymous_block_are_cut_by_their_block_container() {
    // The text is wrapped in an anonymous block, which doesn't inherit `text-overflow`
    let body = format!("{LONG}<div></div>");
    assert!(ends_in_dots(&render(ELLIPSED, &body)));
}

#[test]
fn an_inline_box_past_the_cut_is_hidden_whole() {
    // The box starts inside the 200px block, at 2 letters in, and ends past it
    let body = r#"HH<span style="display:inline-block; width:150px; height:30px;
        background:#00f"></span>"#;
    assert!(render(CLIPPED, body).chunks_exact(4).any(is_blue));
    assert!(!render(ELLIPSED, body).chunks_exact(4).any(is_blue));
}

#[test]
fn a_custom_string_marks_the_cut() {
    // The marker `|` has ink as tall as the letters, so the line does not end in dots
    let marker = "overflow:hidden; text-overflow:'|'";
    let marked = render(marker, LONG);
    assert!(marked != render(CLIPPED, LONG));
    assert!(!ends_in_dots(&marked));
}

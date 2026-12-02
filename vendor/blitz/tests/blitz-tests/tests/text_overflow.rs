//! `text-overflow: ellipsis` cuts a line that overflows its block's end edge, and draws `…` in place
//! of what it hides.

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_paint::paint_scene;
use blitz_traits::shell::Viewport;
use blitz_test_harness::{Harness, HarnessOptions};

const WIDTH: u32 = 400;
const HEIGHT: u32 = 100;

/// The style of the block that holds the text, before `block_style`.
const BLOCK: &str = "width:200px; white-space:nowrap; font-size:40px; line-height:60px; color:#f00";

/// The page, with `body` in a 200px wide block (`#block`) of 40px red text.
fn page(block_style: &str, body: &str) -> Harness {
    page_at(1.0, block_style, body)
}

fn page_at(scale: f32, block_style: &str, body: &str) -> Harness {
    let html = format!(
        r#"<html><body style="margin:0; background:#fff">
        <div id="block" style="{BLOCK}; {block_style}">{body}</div>
        </body></html>"#
    );
    let options = HarnessOptions {
        scale,
        ..Default::default()
    };
    let mut harness = Harness::from_html_with(&html, options);
    harness.pump();
    harness
}

fn paint(harness: &mut Harness) -> Vec<u8> {
    paint_at(1.0, harness)
}

fn paint_at(scale: f32, harness: &mut Harness) -> Vec<u8> {
    let (width, height) = ((WIDTH as f32 * scale) as u32, (HEIGHT as f32 * scale) as u32);
    let mut doc = harness.base_mut();
    render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| paint_scene(scene, &mut doc, scale as f64, width, height, 0, 0),
        width,
        height,
    )
}

/// The page painted, with `body` in a 200px wide block of 40px red text.
fn render(block_style: &str, body: &str) -> Vec<u8> {
    paint(&mut page(block_style, body))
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
fn the_ellipsis_follows_the_last_letter_kept_not_the_spaces_after_it() {
    // Kept as typed, the spaces run past the edge, and the cut falls among them
    let spaced = format!("H{}H", " ".repeat(30));
    let ellipsed = render(&format!("{ELLIPSED}; white-space:pre"), &spaced);
    assert!(ends_in_dots(&ellipsed));
    // One letter and the dots: a 40px `H` and `…` are each under 40px wide
    let right = red_pixels(&ellipsed).iter().map(|&(x, _)| x).max().unwrap();
    assert!(right < 90, "the dots end at x = {right}");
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

#[test]
fn a_marker_is_laid_out_again_only_when_its_style_changes() {
    let mut harness = page(ELLIPSED, LONG);
    paint(&mut harness);
    let block = harness.base().query_selector("#block").unwrap().unwrap();
    let marker = |harness: &Harness| {
        let doc = harness.base();
        let layout = doc.get_node(block).unwrap().element_data().unwrap();
        let marker = layout.inline_layout_data.as_ref().unwrap().overflow_marker.as_deref();
        marker.map(|marker| marker as *const _)
    };
    let before = marker(&harness).expect("no marker");

    // New text in the same style keeps the marker
    let text = harness.base().get_node(block).unwrap().children[0];
    harness.base_mut().mutate().set_node_text(text, "HHHHHHHHHHHHHHHHHHHHHH");
    harness.pump();
    assert_eq!(marker(&harness), Some(before));
    assert!(ends_in_dots(&paint(&mut harness)));

    // Each change of style paints what a page built in it paints
    for block_style in [
        "overflow:hidden; text-overflow:'|'",
        "overflow:hidden; text-overflow:'|'; font-size:20px",
        "overflow:hidden; text-overflow:ellipsis; font-size:20px",
        "overflow:hidden; text-overflow:ellipsis; font-size:20px; color:#00f",
        CLIPPED,
        ELLIPSED,
    ] {
        let style = format!("{BLOCK}; {block_style}");
        let mut doc = harness.base_mut();
        doc.mutate().set_attribute(block, blitz_dom::qual_name!("style"), &style);
        drop(doc);
        harness.pump();
        let fresh = render(block_style, "HHHHHHHHHHHHHHHHHHHHHH");
        assert!(paint(&mut harness) == fresh, "{block_style}");
    }
}

#[test]
fn a_marker_is_laid_out_again_at_a_new_scale() {
    let mut harness = page(ELLIPSED, LONG);
    paint(&mut harness);
    let viewport = harness.base().viewport().clone();
    let (width, height) = viewport.window_size;
    let scaled = Viewport::new(width, height, 2.0, viewport.color_scheme);
    harness.base_mut().set_viewport(scaled);
    harness.pump();
    assert!(paint_at(2.0, &mut harness) == paint_at(2.0, &mut page_at(2.0, ELLIPSED, LONG)));
}

/// What a screenful of ellipsed rows costs to build again when each row's text changes, as each
/// key typed in a filter changes the marks of every row it shows.
#[test]
#[ignore]
fn rows_built_again_timings() {
    let rows: String = (0..40)
        .map(|row| {
            format!(
                r#"<div style="display:flex"><div id="r{row}" style="width:200px; white-space:nowrap;
                font-size:16px; {ELLIPSED}">row {row} {LONG}</div><div style="width:100px;
                white-space:nowrap; font-size:16px; {ELLIPSED}">{LONG}</div></div>"#
            )
        })
        .collect();
    let html = format!(r#"<html><body style="margin:0">{rows}</body></html>"#);
    let mut harness = Harness::from_html(&html);
    harness.pump();
    let texts: Vec<_> = (0..40)
        .map(|row| {
            let doc = harness.base();
            let id = doc.query_selector(&format!("#r{row}")).unwrap().unwrap();
            doc.get_node(id).unwrap().children[0]
        })
        .collect();
    let mut times = Vec::new();
    for round in 0..200 {
        let mut doc = harness.base_mut();
        for (row, &text) in texts.iter().enumerate() {
            doc.mutate().set_node_text(text, &format!("row {row} {round} {LONG}"));
        }
        drop(doc);
        let start = std::time::Instant::now();
        harness.pump();
        times.push(start.elapsed());
    }
    times.sort();
    eprintln!("40 rows built again: min {:?}, p50 {:?}", times[0], times[times.len() / 2]);
}

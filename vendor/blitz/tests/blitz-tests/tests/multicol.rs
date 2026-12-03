//! Multi-column layout: boxes in columns after the first are hit, measured,
//! focused and scrolled to where their column box shows them, and a container
//! that becomes multicol (or whose content changes) is laid out again.

use std::sync::Arc;

use anyrender::Scene;
use anyrender::recording::RenderCommand;
use blitz_paint::paint_scene;

use blitz_dom::{BoundingRect, DocumentConfig, ScrollBehavior, ScrollLogicalPosition};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::node_id::NodeId;
use blitz_traits::shell::{ColorScheme, Viewport};
use markup5ever::{LocalName, QualName, ns};

// Columns of 200px with a 20px gap and 100px high: two 40px blocks fit in a
// column, so block `k` is in column `k / 2`, `(k % 2) * 40` px down.
const STYLE: &str = r#"
    body { margin: 0; }
    #outer { height: 300px; overflow-y: auto; }
    #strip { width: 420px; overflow-x: auto; overflow-y: hidden; margin-top: 10px; }
    .mc { height: 100px; column-width: 200px; column-gap: 20px; }
    .b { height: 40px; }
    .s { column-span: all; height: 30px; }
"#;

fn doc_with(class: &str, body: &str, incremental: bool) -> HtmlDocument {
    let html = format!(
        "<!DOCTYPE html><html><head><style>{STYLE}</style></head><body>\
         <div id=outer><div id=strip class='{class}'>{body}</div>\
         <div style='height: 1000px'></div></div></body></html>"
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(600, 400, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.set_incremental_layout(incremental);
    doc.resolve(0.0);
    doc
}

fn blocks(count: usize) -> String {
    (0..count)
        .map(|k| format!("<div class=b id=b{k} tabindex=0>{k}</div>"))
        .collect()
}

fn id(doc: &HtmlDocument, selector: &str) -> NodeId {
    doc.query_selector(selector).unwrap().expect(selector)
}

fn rect(doc: &HtmlDocument, selector: &str) -> (f64, f64, f64, f64) {
    let r = doc.get_client_bounding_rect(id(doc, selector)).unwrap();
    (r.x, r.y, r.width, r.height)
}

/// Where block `k` shows with the strip scrolled by `scroll_x`: (x, y).
fn expected(k: usize, scroll_x: f64) -> (f64, f64) {
    (
        (k / 2) as f64 * 220.0 - scroll_x,
        10.0 + (k % 2) as f64 * 40.0,
    )
}

#[test]
fn boxes_in_later_columns_report_their_column_position() {
    for incremental in [false, true] {
        let doc = doc_with("mc", &blocks(10), incremental);
        for k in [0, 1, 2, 5, 9] {
            let (x, y, w, h) = rect(&doc, &format!("#b{k}"));
            assert_eq!((x, y), expected(k, 0.0), "b{k} incremental={incremental}");
            assert_eq!((w, h), (200.0, 40.0));
        }
        let node = doc.get_node(id(&doc, "#b5")).unwrap();
        let pos = node.absolute_position(0.0, 0.0);
        assert_eq!((pos.x as f64, pos.y as f64), expected(5, 0.0));
    }
}

#[test]
fn points_in_later_columns_hit_the_box_shown_there() {
    let mut doc = doc_with("mc", &blocks(10), true);
    let hit = |doc: &HtmlDocument, k: usize, scroll_x: f64| {
        let (x, y) = expected(k, scroll_x);
        doc.element_from_point(x as f32 + 100.0, y as f32 + 20.0)
    };
    for k in [0, 1, 2, 3] {
        assert_eq!(hit(&doc, k, 0.0), Some(id(&doc, &format!("#b{k}"))), "b{k}");
    }
    // The gap between columns shows no block.
    assert_eq!(
        doc.element_from_point(210.0, 30.0),
        Some(id(&doc, "#strip"))
    );
    let strip = id(&doc, "#strip");
    std::ops::DerefMut::deref_mut(&mut doc).scroll_to(strip, 440.0, 0.0, ScrollBehavior::Instant);
    for k in [4, 5, 6, 7] {
        assert_eq!(
            hit(&doc, k, 440.0),
            Some(id(&doc, &format!("#b{k}"))),
            "b{k}"
        );
    }
    std::ops::DerefMut::deref_mut(&mut doc).scroll_to(strip, 660.0, 0.0, ScrollBehavior::Instant);
    assert_eq!(hit(&doc, 9, 660.0), Some(id(&doc, "#b9")));
    let (x, y) = expected(9, 660.0);
    // Below the last block of the last column is no block either.
    assert_eq!(
        doc.element_from_point(x as f32 + 100.0, y as f32 + 45.0),
        Some(strip)
    );
}

#[test]
fn scrolling_into_view_scrolls_the_strip_to_the_column() {
    let mut doc = doc_with("mc", &blocks(10), true);
    let strip = id(&doc, "#strip");
    let b7 = id(&doc, "#b7");
    std::ops::DerefMut::deref_mut(&mut doc).scroll_into_view(
        b7,
        ScrollBehavior::Instant,
        ScrollLogicalPosition::Nearest,
        ScrollLogicalPosition::Nearest,
    );
    // Column 3 is at 660..860; the strip's 420px scrollport ends it at its
    // right edge.
    let scroll = *doc.get_node(strip).unwrap().scroll_offset();
    assert_eq!((scroll.x, scroll.y), (440.0, 0.0));
    let (x, y, _, _) = rect(&doc, "#b7");
    assert_eq!((x, y), expected(7, 440.0));
    // The outer scroller and the viewport needed no move.
    assert_eq!(
        doc.get_node(id(&doc, "#outer")).unwrap().scroll_offset().y,
        0.0
    );
    assert_eq!(doc.viewport_scroll().x, 0.0);
}

#[test]
fn moving_the_focus_scrolls_every_scroller_on_the_way() {
    let mut doc = doc_with("mc", &blocks(10), true);
    let outer = id(&doc, "#outer");
    // Scroll the outer box past the strip, so the strip itself is out of view.
    std::ops::DerefMut::deref_mut(&mut doc).scroll_to(outer, 0.0, 500.0, ScrollBehavior::Instant);
    let b8 = id(&doc, "#b8");
    assert!(doc.set_focus_to(b8));
    doc.focus_prev_node();
    assert_eq!(doc.get_focussed_node_id(), Some(id(&doc, "#b7")));
    let strip_scroll = doc.get_node(id(&doc, "#strip")).unwrap().scroll_offset().x;
    assert_eq!(strip_scroll, 440.0);
    let outer_scroll = doc.get_node(outer).unwrap().scroll_offset().y;
    // b7 is 50..90 below the outer box's top: nearest brings its top into view.
    assert_eq!(outer_scroll, 50.0);
    let (x, y, _, _) = rect(&doc, "#b7");
    assert_eq!((x, y), (220.0, 0.0));
}

#[test]
fn a_box_that_becomes_multicol_is_laid_out_in_columns() {
    for incremental in [false, true] {
        let mut doc = doc_with("", &blocks(6), incremental);
        assert_eq!(rect(&doc, "#b5").1, 10.0 + 5.0 * 40.0);
        let strip = id(&doc, "#strip");
        doc.mutate().set_attribute(
            strip,
            QualName::new(None, ns!(), LocalName::from("class")),
            "mc",
        );
        doc.resolve(0.0);
        let (x, y, _, _) = rect(&doc, "#b5");
        assert_eq!((x, y), expected(5, 0.0), "incremental={incremental}");
        // And back
        doc.mutate().set_attribute(
            strip,
            QualName::new(None, ns!(), LocalName::from("class")),
            "",
        );
        doc.resolve(0.0);
        assert_eq!(
            rect(&doc, "#b5").1,
            10.0 + 5.0 * 40.0,
            "incremental={incremental}"
        );
    }
}

#[test]
fn content_added_to_a_multicol_flows_into_new_columns() {
    let mut doc = doc_with("mc", &blocks(3), true);
    let strip = id(&doc, "#strip");
    let b2 = id(&doc, "#b2");
    // A taller last block, as when text streams into it
    doc.mutate().set_attribute(
        b2,
        QualName::new(None, ns!(), LocalName::from("style")),
        "height: 80px",
    );
    doc.resolve(0.0);
    let node = doc.get_node(strip).unwrap();
    let columns = node.element_data().unwrap().multicol.as_deref().unwrap();
    assert_eq!(columns.column_count, 2);
    let (x, y, _, h) = rect(&doc, "#b2");
    assert_eq!((x, y, h), (220.0, 10.0, 80.0));
    // Seven more blocks: five columns
    doc.mutate().set_inner_html(
        strip,
        &blocks(10).replacen("class=b id=b2", "class=b id=b2 style='height: 80px'", 1),
    );
    doc.resolve(0.0);
    let node = doc.get_node(strip).unwrap();
    let columns = node.element_data().unwrap().multicol.as_deref().unwrap();
    // b0 b1 | b2 (80) | b3 b4 | b5 b6 | b7 b8 | b9
    assert_eq!(columns.column_count, 6);
    let (x, y, _, _) = rect(&doc, "#b9");
    assert_eq!((x, y), (5.0 * 220.0, 10.0));
}

#[test]
fn text_directly_in_a_multicol_is_laid_out_in_columns() {
    // Five 20px lines in columns 50px high. A column fits two lines, and
    // orphans and widows of 2 allow breaks only after lines 2 and 3: lines
    // 1-2 | 3 | 4-5.
    let line = "<span style='display: inline-block; vertical-align: top; width: 190px; height: 20px'></span>";
    let html = format!(
        "<!DOCTYPE html><html><head><style>body {{ margin: 0 }}</style></head><body>\
         <div id=mc style='width: 420px; height: 50px; column-width: 200px; column-gap: 20px; \
         line-height: 20px; font-size: 10px'>{}<span id=last style='display: inline-block; \
         vertical-align: top; width: 20px; height: 20px'></span></div></body></html>",
        line.repeat(4)
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(600, 400, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    let mc = doc.get_node(id(&doc, "#mc")).unwrap();
    assert!(!mc.flags.is_inline_root());
    let columns = mc.element_data().unwrap().multicol.as_deref().unwrap();
    assert_eq!(columns.column_count, 3);
    let (x, y, _, _) = rect(&doc, "#last");
    assert_eq!((x, y), (440.0, 20.0));
}

#[test]
fn a_br_at_the_end_starts_no_line_to_balance() {
    // Four 20px lines, each ended by a `<br>`, balance into two columns of
    // two lines: the last `<br>` starts no fifth line.
    let line = "<span style='display: inline-block; vertical-align: top; width: 100px; \
                height: 20px'></span><br>";
    let body = format!(
        "<div id=mc style='columns: 2; column-gap: 20px; line-height: 20px; font-size: 10px'>\
         {}</div>",
        line.repeat(4)
    );
    let doc = doc_with("", &body, false);
    assert_eq!(rect(&doc, "#mc").3, 40.0);
}

#[test]
fn a_spanner_in_a_content_sized_multicol_sits_between_rows_of_columns() {
    // The 80px block balances into a row of two 40px columns, the spanner goes
    // across below it, and the 40px block after it balances into a row of
    // two 20px columns below that.
    let body = "<div id=mc style='width: 420px; columns: 2; column-gap: 20px'>\
                <div id=before style='height: 80px'></div>\
                <div id=spanner style='column-span: all; height: 30px'></div>\
                <div id=after style='height: 40px'></div></div>";
    let doc = doc_with("", body, false);
    assert_eq!(rect(&doc, "#mc").3, 40.0 + 30.0 + 20.0);
    assert_eq!(rect(&doc, "#spanner"), (0.0, 50.0, 420.0, 30.0));
    // In both columns of the second row.
    assert_eq!(rect(&doc, "#after"), (0.0, 80.0, 420.0, 20.0));
}

#[test]
fn balancing_cuts_a_plain_block_but_not_a_scroll_container() {
    // An 80px empty block balances into two columns of 40px; an 80px scroll
    // container cannot be cut, so the columns are as tall as it is.
    let body = "<div id=plain style='columns: 2; column-gap: 20px'>\
                <div style='height: 80px'></div></div>\
                <div id=scroller style='columns: 2; column-gap: 20px'>\
                <div id=inner style='height: 80px; overflow: hidden'></div></div>";
    let doc = doc_with("", body, false);
    assert_eq!(rect(&doc, "#plain").3, 40.0);
    assert_eq!(rect(&doc, "#scroller").3, 80.0);
    assert_eq!(rect(&doc, "#inner"), (0.0, 50.0, 200.0, 80.0));
}

#[test]
fn a_shrink_to_fit_multicol_is_as_wide_as_its_columns_of_content() {
    // Two columns of the content's 100px, with a 20px gap.
    let body = "<div id=mc style='display: inline-block; columns: 2; column-gap: 20px'>\
                <div style='width: 100px; height: 80px'></div></div>";
    let doc = doc_with("", body, false);
    let (_, _, width, height) = rect(&doc, "#mc");
    assert_eq!((width, height), (220.0, 40.0));
}

#[test]
fn a_rect_in_a_paragraph_shows_in_the_column_box_of_its_line() {
    // Five 20px lines in one paragraph, in columns 50px high: lines 1-2 |
    // 3 | 4-5, as in `text_directly_in_a_multicol_is_laid_out_in_columns`.
    let line = "<span style='display: inline-block; vertical-align: top; width: 190px; height: 20px'></span>";
    let html = format!(
        "<!DOCTYPE html><html><head><style>body {{ margin: 0 }}</style></head><body>\
         <div style='width: 420px; height: 50px; column-width: 200px; column-gap: 20px; \
         line-height: 20px; font-size: 10px'><p id=p style='margin: 0; padding-left: 3px'>{}</p>\
         </div></body></html>",
        line.repeat(5)
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(600, 400, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    let p = id(&doc, "#p");
    let at = |top: f64| {
        let r = doc
            .get_client_rect_in(
                p,
                BoundingRect {
                    x: 3.0,
                    y: top,
                    width: 10.0,
                    height: 20.0,
                },
            )
            .unwrap();
        (r.x, r.y, r.width, r.height)
    };
    assert_eq!(at(0.0), (3.0, 0.0, 10.0, 20.0));
    assert_eq!(at(20.0), (3.0, 20.0, 10.0, 20.0));
    // Line 3 is at the top of the second column, lines 4 and 5 of the third.
    assert_eq!(at(40.0), (223.0, 0.0, 10.0, 20.0));
    assert_eq!(at(80.0), (443.0, 20.0, 10.0, 20.0));
}

#[test]
fn later_columns_scrolled_into_view_are_painted() {
    // One 200px column a page: the container's own box is the first column
    // only, and with the strip scrolled to the third column it is out of
    // view while its third and fourth columns show.
    let mut doc = doc_with(
        "",
        &format!("<div class=mc style='width: 200px'>{}</div>", blocks(8)),
        false,
    );
    let strip = id(&doc, "#strip");
    std::ops::DerefMut::deref_mut(&mut doc).scroll_to(strip, 440.0, 0.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    let mut scene = Scene::default();
    paint_scene(&mut scene, &mut doc, 1.0, 600, 400, 0, 0);
    let drawn: Vec<f64> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(run) => {
                let x = run.glyphs.first()?.x as f64;
                let [a, _, _, _, e, _] = run.transform.as_coeffs();
                Some(a * x + e)
            }
            _ => None,
        })
        .filter(|x| (0.0..420.0).contains(x))
        .collect();
    // The third column's blocks at 0, the fourth's at 220. (A line at a
    // column's edge may be drawn for both column boxes, clipped by each.)
    assert!(drawn.iter().any(|x| *x < 200.0), "{drawn:?}");
    assert!(drawn.iter().any(|x| *x >= 220.0), "{drawn:?}");
}

#[test]
fn a_spanner_lifted_to_the_page_top_leaves_a_margin_between_its_neighbours() {
    // 20px blocks 10px apart, and a spanner between b1 and b2: it goes to
    // the top of the page, across both columns, and the first column shows
    // b0, b1 and then b2 a margin below b1, as without the spanner, not
    // touching it (nor the spanner's two margins apart).
    let mut doc = doc_with(
        "",
        "<div class=mc style='height: 200px'>\
         <div id=b0 style='height: 20px; margin: 10px 0'></div>\
         <div id=b1 style='height: 20px; margin: 10px 0'></div>\
         <div id=spanner style='column-span: all; height: 30px; margin: 10px 0'></div>\
         <div id=b2 style='height: 20px; margin: 10px 0'></div>\
         </div>",
        false,
    );
    doc.resolve(0.0);
    let (b1_x, b1_y, _, b1_h) = rect(&doc, "#b1");
    let (b2_x, b2_y, _, _) = rect(&doc, "#b2");
    let (_, spanner_y, _, _) = rect(&doc, "#spanner");
    assert!(spanner_y < b1_y, "the spanner is at the page top");
    assert_eq!(b2_x, b1_x, "b2 is in b1's column");
    assert_eq!(b2_y - (b1_y + b1_h), 10.0);
}

#[test]
fn a_spanner_with_its_own_formatting_context_goes_across_the_page() {
    // A grid, a flex box and a flow root are laid out outside the column's
    // block formatting context; spanning, each is as wide as the two columns
    // and their gap, as a plain block spanner is.
    let mut doc = doc_with(
        "",
        "<div class=mc style='height: 200px'>\
         <div class=b></div>\
         <div id=block class=s></div>\
         <div id=grid class=s style='display: grid; grid-template-columns: auto 50px'><div></div><div></div></div>\
         <div id=flex class=s style='display: flex'><div></div></div>\
         <div id=root class=s style='display: flow-root'></div>\
         <div class=b></div>\
         </div>",
        false,
    );
    doc.resolve(0.0);
    for selector in ["#block", "#grid", "#flex", "#root"] {
        let (x, _, width, _) = rect(&doc, selector);
        assert_eq!((x, width), (0.0, 420.0), "{selector}");
    }
}

#[test]
fn balanced_columns_stop_at_the_max_height_and_overflow_past_it() {
    // Four 40px blocks balance into two columns of 80px, under a max height of
    // 100px. Six would balance into columns of 120px: the columns are 100px,
    // two blocks each, and the third column overflows past the 420px box.
    let short = format!(
        "<div id=mc style='width: 420px; max-height: 100px; column-width: 200px; \
         column-gap: 20px'>{}</div>",
        blocks(4)
    );
    let doc = doc_with("", &short, false);
    assert_eq!(rect(&doc, "#mc").3, 80.0);
    assert_eq!(rect(&doc, "#b2"), (220.0, 10.0, 200.0, 40.0));
    let tall = format!(
        "<div id=mc style='width: 420px; max-height: 100px; column-width: 200px; \
         column-gap: 20px'>{}</div>",
        blocks(6)
    );
    let doc = doc_with("", &tall, false);
    assert_eq!(rect(&doc, "#mc").3, 100.0);
    assert_eq!(rect(&doc, "#b2"), (220.0, 10.0, 200.0, 40.0));
    assert_eq!(rect(&doc, "#b4"), (440.0, 10.0, 200.0, 40.0));
}

/// A rho strip (`--rho-column-strip`) 420px wide and at most 100px high, of
/// columns 200px wide and 20px apart, holding `body`. It scrolls sideways
/// itself, as a strip of a thread does.
fn rho_strip(floor: &str, body: &str) -> HtmlDocument {
    rho_strip_in("{}", floor, body, false)
}

/// [`rho_strip`] in `around` (where its `{}` is), laid out incrementally or
/// not.
fn rho_strip_in(around: &str, floor: &str, body: &str, incremental: bool) -> HtmlDocument {
    let strip = format!(
        "<div id=mc style='width: 420px; max-height: 100px; column-width: 200px; \
         column-gap: 20px; overflow-x: auto; overflow-y: hidden; line-height: 20px; \
         font-size: 10px; --rho-column-strip: {floor}'>{body}</div>"
    );
    doc_with("", &around.replace("{}", &strip), incremental)
}

fn multicol(doc: &HtmlDocument) -> Option<&blitz_dom::MulticolLayout> {
    let node = doc.get_node(id(doc, "#mc")).unwrap();
    node.element_data().unwrap().multicol.as_deref()
}

/// `count` 40px blocks that a column break does not cut.
fn whole_blocks(count: usize) -> String {
    (0..count)
        .map(|k| format!("<div class=b id=b{k} style='overflow: hidden'>{k}</div>"))
        .collect()
}

/// Lines 20px high, each a 100px box.
fn lines(count: usize) -> String {
    let line = "<span style='display: inline-block; vertical-align: top; width: 100px; \
                height: 20px'></span><br>";
    line.repeat(count)
}

#[test]
fn a_rho_strip_that_fits_its_max_height_in_one_column_is_an_ordinary_block() {
    // Two 40px blocks: 80px at the box's own width, no columns.
    let doc = rho_strip("0.5", &whole_blocks(2));
    assert!(multicol(&doc).is_none());
    assert_eq!(rect(&doc, "#mc").3, 80.0);
    assert_eq!(rect(&doc, "#b1"), (0.0, 50.0, 420.0, 40.0));
    // A max height exactly its height still holds it.
    let doc = rho_strip(
        "0.5",
        &format!("{}<div style='height: 20px'></div>", blocks(2)),
    );
    assert!(multicol(&doc).is_none());
    assert_eq!(rect(&doc, "#mc").3, 100.0);
}

#[test]
fn a_rho_strip_in_two_columns_balances_them() {
    // Three 40px blocks, 120px in one column: two columns, two blocks and
    // one, balanced at 80px, not the max height's 100px.
    let doc = rho_strip("0.5", &whole_blocks(3));
    let columns = multicol(&doc).expect("in columns");
    assert_eq!((columns.column_count, columns.column_width), (2, 200.0));
    assert_eq!(rect(&doc, "#mc").3, 80.0);
    assert_eq!(rect(&doc, "#b2"), (220.0, 10.0, 200.0, 40.0));
    // Seven 20px lines: 100px holds five and two; balanced they are four and
    // three, 80px.
    let doc = rho_strip("0.5", &lines(7));
    assert_eq!(multicol(&doc).unwrap().column_count, 2);
    assert_eq!(rect(&doc, "#mc").3, 80.0);
}

#[test]
fn a_rho_strip_of_three_columns_or_more_lowers_them_to_even_out_the_last() {
    // Twelve lines: at the max height 5, 5 and 2, the last column mostly
    // empty. Four a column, 80px, fill all three, losing a fifth of the
    // height.
    let doc = rho_strip("0.5", &lines(12));
    assert_eq!(multicol(&doc).unwrap().column_count, 3);
    assert_eq!(rect(&doc, "#mc").3, 80.0);
    // Without the extension, the columns are the max height.
    let doc = doc_with(
        "",
        &format!(
            "<div id=mc style='width: 500px; max-height: 100px; column-width: 200px; \
             column-gap: 20px; line-height: 20px; font-size: 10px'>{}</div>",
            lines(12)
        ),
        false,
    );
    assert_eq!(rect(&doc, "#mc").3, 100.0);
    // A floor of 0.95 tries no height under 95px; 4 lines a column needs
    // the box under 100px, which 99px is.
    let doc = rho_strip("0.95", &lines(12));
    assert_eq!(rect(&doc, "#mc").3, 80.0);
    // A floor of 1 keeps the max height.
    let doc = rho_strip("1", &lines(12));
    assert_eq!(rect(&doc, "#mc").3, 100.0);
}

#[test]
fn a_rho_strip_keeps_the_max_height_when_lower_would_take_another_column() {
    // Fourteen lines: 5, 5 and 4 at the max height. Four a column would take
    // a fourth column.
    let doc = rho_strip("0.5", &lines(14));
    assert_eq!(multicol(&doc).unwrap().column_count, 3);
    assert_eq!(rect(&doc, "#mc").3, 100.0);
}

#[test]
fn a_rho_strip_scrolls_itself_to_a_later_column() {
    // Ten 40px blocks, two a column: five columns, two in the 420px box,
    // which is its own scroller.
    let mut doc = rho_strip("0.5", &whole_blocks(10));
    let mc = id(&doc, "#mc");
    let b7 = id(&doc, "#b7");
    std::ops::DerefMut::deref_mut(&mut doc).scroll_into_view(
        b7,
        ScrollBehavior::Instant,
        ScrollLogicalPosition::Nearest,
        ScrollLogicalPosition::Nearest,
    );
    // Column 4 is at 660..860: the scrollport ends at its right edge.
    assert_eq!(doc.get_node(mc).unwrap().scroll_offset().x, 440.0);
    assert_eq!(rect(&doc, "#b7"), (220.0, 50.0, 200.0, 40.0));
    assert_eq!(doc.element_from_point(320.0, 70.0), Some(b7));
    // The strip around it needed no move.
    assert_eq!(
        doc.get_node(id(&doc, "#strip")).unwrap().scroll_offset().x,
        0.0
    );
}

#[test]
fn a_rho_strip_measured_by_its_container_is_as_tall_as_it_is_laid_out() {
    // A grid row of `auto` height is as tall as the strip measured: 80px for
    // two blocks in one column, 100px when they fill the max height
    // exactly, and 60px for six lines, 120px in one column, balanced three
    // and three.
    let grid = "<div id=grid style='display: grid; align-items: start'>{}</div>";
    for (body, height, columns) in [
        (whole_blocks(2), 80.0, false),
        (
            format!("{}<div style='height: 20px'></div>", whole_blocks(2)),
            100.0,
            false,
        ),
        (lines(6), 60.0, true),
    ] {
        let doc = rho_strip_in(grid, "0.5", &body, false);
        assert_eq!(multicol(&doc).is_some(), columns, "{body}");
        assert_eq!(rect(&doc, "#mc").3, height, "{body}");
        assert_eq!(rect(&doc, "#grid").3, height, "{body}");
    }
}

#[test]
fn a_rho_strip_laid_out_again_as_lines_stream_in_is_laid_out_as_new() {
    // Lines streamed into the first of two paragraphs take the strip from
    // one column (up to five lines) to two balanced and then three or more,
    // and an edit of the second paragraph takes it back to one. Each time,
    // every line and the columns are where a new document of the same
    // content has them.
    let body = |first: usize, second: usize| {
        format!(
            "<p id=p style='margin: 0'>{}</p><p id=q style='margin: 0'>{}</p>",
            lines(first),
            lines(second)
        )
    };
    let shown = |doc: &HtmlDocument| {
        let lines: Vec<_> = (doc.query_selector_all("#mc span").unwrap().into_iter())
            .map(|line| {
                let r = doc.get_client_bounding_rect(line).unwrap();
                (r.x, r.y, r.width, r.height)
            })
            .collect();
        let columns = multicol(doc).map(|columns| {
            format!(
                "{} {} {:?}",
                columns.column_count, columns.column_width, columns.segments
            )
        });
        (lines, rect(doc, "#mc"), columns)
    };
    let mut doc = rho_strip_in("{}", "0.5", &body(1, 2), true);
    let mut counts = Vec::new();
    for first in 2..=16 {
        let p = id(&doc, "#p");
        doc.mutate().set_inner_html(p, &lines(first));
        doc.resolve(0.0);
        let new = rho_strip_in("{}", "0.5", &body(first, 2), false);
        assert_eq!(shown(&doc), shown(&new), "{first} lines streamed");
        counts.push(multicol(&doc).map_or(1, |columns| columns.column_count));
    }
    // Three lines (one and two) fit; 2 + 16 lines take four columns of five.
    assert_eq!(counts.first(), Some(&1));
    assert_eq!(counts.last(), Some(&4));
    let q = id(&doc, "#q");
    doc.mutate().set_inner_html(q, "");
    let p = id(&doc, "#p");
    doc.mutate().set_inner_html(p, &lines(4));
    doc.resolve(0.0);
    let new = rho_strip_in("{}", "0.5", &body(4, 0), false);
    assert_eq!(shown(&doc), shown(&new), "back to four lines");
    assert!(multicol(&doc).is_none());
}

#[test]
fn a_rho_strip_widened_by_a_column_keeps_its_columns_lines() {
    // Widened from 420px to 640px, the strip fits three columns of 200px
    // instead of two: its columns are as wide as before, and it measures its
    // content at its new width. The lines in the columns are still broken at
    // 200px, where a new document of the same content has them.
    let words = "<span style='display: inline-block; width: 30px; height: 20px'></span> ";
    let body = format!("<p id=p style='margin: 0'>{}</p>", words.repeat(150));
    let shown = |doc: &HtmlDocument| {
        let words: Vec<_> = (doc.query_selector_all("#mc span").unwrap().into_iter())
            .map(|word| {
                let r = doc.get_client_bounding_rect(word).unwrap();
                (r.x, r.y)
            })
            .collect();
        let columns = multicol(doc).map(|columns| {
            format!(
                "{} {} {:?}",
                columns.column_count, columns.column_width, columns.segments
            )
        });
        (words, rect(doc, "#mc"), columns)
    };
    let mut doc = rho_strip_in("{}", "0.5", &body, true);
    let mc = id(&doc, "#mc");
    let style = doc
        .get_node(mc)
        .unwrap()
        .attr(LocalName::from("style"))
        .unwrap()
        .to_string();
    let wide = style.replace("width: 420px", "width: 640px");
    doc.mutate().set_attribute(
        mc,
        QualName::new(None, ns!(), LocalName::from("style")),
        &wide,
    );
    doc.resolve(0.0);
    let new = rho_strip_in("{}", "0.5", &body, false);
    let new_mc = id(&new, "#mc");
    let mut new = new;
    new.mutate().set_attribute(
        new_mc,
        QualName::new(None, ns!(), LocalName::from("style")),
        &wide,
    );
    new.resolve(0.0);
    assert_eq!(
        multicol(&doc).map(|columns| columns.column_width),
        Some(200.0)
    );
    assert_eq!(shown(&doc), shown(&new));
}


/// `paragraphs` paragraphs (`#p0`, `#p1`, ...) of twelve 49px words, each in
/// a box, all but the last `margin` px apart: 20px lines of three words at
/// the strip's 200px columns and of four as one column, where each is 210px
/// wide.
fn words_pulled_together(paragraphs: usize, margin: f32) -> String {
    (0..paragraphs)
        .map(|k| {
            let margin = if k + 1 < paragraphs { margin } else { 0.0 };
            format!(
                "<div style='margin-bottom: {margin}px'>\
                 <p id=p{k} style='margin: 0; max-width: 210px'>{}</p></div>",
                twelve_words()
            )
        })
        .collect()
}

fn twelve_words() -> String {
    "<span style='display: inline-block; vertical-align: top; width: 49px; height: 20px'></span> "
        .repeat(12)
}

/// How far each 49px word of `#mc` reaches into its column: its right edge,
/// less the left edge of the 200px column (220px apart) it starts in. (A line
/// across a column break, which the paragraphs pulled together have, is in
/// both columns, and so is the box of a word on it.)
fn reach_in_column(doc: &HtmlDocument) -> Vec<f64> {
    let left = rect(doc, "#mc").0;
    (doc.query_selector_all("#mc span").unwrap().into_iter())
        .map(|word| (doc.get_client_bounding_rect(word).unwrap().x - left) % 220.0 + 49.0)
        .collect()
}

/// Where the words of `#mc` show, and its box and columns.
fn words_shown(doc: &HtmlDocument) -> (Vec<(f64, f64)>, (f64, f64, f64, f64), Option<String>) {
    let words = (doc.query_selector_all("#mc span").unwrap().into_iter())
        .map(|word| {
            let r = doc.get_client_bounding_rect(word).unwrap();
            (r.x, r.y)
        })
        .collect();
    let columns = multicol(doc).map(|columns| {
        format!("{} {} {:?}", columns.column_count, columns.column_width, columns.segments)
    });
    (words, rect(doc, "#mc"), columns)
}

/// The strip of [`words_pulled_together`] laid out again after its first
/// paragraph's words are put in anew. The other paragraphs' words are then as
/// wide as laid out, and their unbroken text over twice the strip's max
/// height: the strip lays its flow out first, and measures one column only
/// if the flow is not over twice the max height.
fn words_put_in_anew(margin: f32) -> HtmlDocument {
    let mut doc = rho_strip_in("{}", "0.5", &words_pulled_together(4, margin), true);
    let p = id(&doc, "#p0");
    doc.mutate().set_inner_html(p, &twelve_words());
    doc.resolve(0.0);
    doc
}

#[test]
fn a_rho_strip_laid_out_in_columns_first_breaks_its_lines_at_the_column_width() {
    // Four paragraphs of four lines are 320px, and pulled 42px together
    // 194px: not over twice the 100px max height, so the strip is measured
    // as one column, of three lines each, 114px: over the max height. The
    // lines in its columns are those of 200px, three words each, not those
    // the measure broke at 210px, as in a strip laid out anew.
    let doc = words_put_in_anew(-42.0);
    let new = rho_strip("0.5", &words_pulled_together(4, -42.0));
    assert!(multicol(&doc).is_some());
    assert_eq!(words_shown(&doc), words_shown(&new));
    let reach = reach_in_column(&doc);
    assert_eq!(reach.len(), 48);
    let widest = reach.into_iter().fold(0.0, f64::max);
    assert!(widest <= 200.0, "a word reaches {widest}px into its column");
}

#[test]
fn a_rho_strip_laid_out_in_columns_first_that_fits_one_column_is_an_ordinary_block() {
    // Pulled 50px together, the four paragraphs are 170px in columns and 90px
    // as one column, which fits the 100px max height: the strip is one
    // column, whose lines are of four words, 210px wide.
    let doc = words_put_in_anew(-50.0);
    let new = rho_strip("0.5", &words_pulled_together(4, -50.0));
    assert!(multicol(&doc).is_none());
    assert_eq!(words_shown(&doc), words_shown(&new));
    assert_eq!(rect(&doc, "#mc").3, 90.0);
    let widest = reach_in_column(&doc).into_iter().fold(0.0, f64::max);
    assert!(widest > 200.0 && widest <= 210.0, "the widest line reaches {widest}px");
}

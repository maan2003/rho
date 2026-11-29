//! `--rho-column-overhang`: an image wider than its column but at most that
//! many columns wide hangs into the next column, whose lines flow around it;
//! a wider one spans the columns; one with no column after it is kept in its
//! column.

use std::sync::Arc;

use blitz_dom::DocumentConfig;
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::node_id::NodeId;
use blitz_traits::shell::{ColorScheme, Viewport};

/// Columns 200px wide and 20px apart, two to the 420px box, with lines 20px
/// high of 30px "words" 4px apart, and images hanging up to 1.4 columns.
const STYLE: &str = "
    body { margin: 0; }
    #mc { width: 420px; column-width: 200px; column-gap: 20px; overflow-x: auto;
          overflow-y: hidden; line-height: 20px; font-size: 10px; word-spacing: 4px;
          text-wrap-style: pretty; --rho-column-overhang: 1.4; }
    p { margin: 0; }
    img { max-width: 100%; height: auto; vertical-align: top; }
    .w { display: inline-block; vertical-align: top; width: 30px; height: 20px; }
    .narrow .w { width: 10px; }
";

const C: f64 = 200.0;
const GAP: f64 = 20.0;

fn doc(container_style: &str, body: &str) -> HtmlDocument {
    doc_laid_out(container_style, body, false)
}

fn doc_laid_out(container_style: &str, body: &str, incremental: bool) -> HtmlDocument {
    let html = format!(
        "<!DOCTYPE html><html><head><style>{STYLE}</style></head><body>\
         <div id=mc style='{container_style}'>{body}</div></body></html>"
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.set_incremental_layout(incremental);
    doc.resolve(0.0);
    doc
}

/// `count` words in a paragraph.
fn words(count: usize) -> String {
    format!("<p>{}</p>", "<span class=w></span> ".repeat(count))
}

/// An image `width` px wide and 100px high where it has the room, as an
/// image of that size is.
fn image(width: u32) -> String {
    format!("<p><img id=img style='width: {width}px; aspect-ratio: {width} / 100'></p>")
}

fn id(doc: &HtmlDocument, selector: &str) -> NodeId {
    doc.query_selector(selector).unwrap().expect(selector)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn right(&self) -> f64 {
        self.x + self.width
    }
    fn bottom(&self) -> f64 {
        self.y + self.height
    }
    fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

fn rect_of(doc: &HtmlDocument, node: NodeId) -> Rect {
    let r = doc.get_client_bounding_rect(node).unwrap();
    Rect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

/// Where every word shows.
fn word_rects(doc: &HtmlDocument) -> Vec<Rect> {
    doc.query_selector_all(".w")
        .unwrap()
        .into_iter()
        .map(|word| rect_of(doc, word))
        .collect()
}

/// The left edge of each line of words in column `column`, by the line's top.
fn line_starts(words: &[Rect], column: usize) -> Vec<(f64, f64)> {
    let left = column as f64 * (C + GAP);
    let mut starts: Vec<(f64, f64)> = Vec::new();
    for word in words.iter().filter(|w| w.x >= left && w.x < left + C + GAP) {
        match starts.iter_mut().find(|(top, _)| *top == word.y) {
            Some((_, start)) => *start = start.min(word.x),
            None => starts.push((word.y, word.x)),
        }
    }
    starts.sort_by(|a, b| a.0.total_cmp(&b.0));
    starts
}

#[test]
fn an_image_up_to_the_overhang_hangs_into_the_next_column_and_its_lines_flow_around_it() {
    // An image 1.2 columns wide at the top of the first column, of 300px
    // columns: it keeps its 240px and hangs 40px into the second column, in
    // which the five lines beside it start at its right edge plus the gap,
    // 260px, and the lines below it at the column's edge, 220px.
    let doc = doc("height: 300px", &format!("{}{}", image(240), words(120)));
    let img = rect_of(&doc, id(&doc, "#img"));
    assert_eq!(
        img,
        Rect {
            x: 0.0,
            y: 0.0,
            width: 240.0,
            height: 100.0
        }
    );
    let words = word_rects(&doc);
    for word in &words {
        assert!(!word.intersects(&img), "{word:?} is under the image");
    }
    let second = line_starts(&words, 1);
    let beside: Vec<_> = second
        .iter()
        .filter(|(top, _)| *top < img.bottom())
        .collect();
    let below: Vec<_> = second
        .iter()
        .filter(|(top, _)| *top >= img.bottom())
        .collect();
    assert_eq!(beside.len(), 5, "{second:?}");
    assert!(
        beside.iter().all(|&&(_, x)| x == img.right() + GAP),
        "{second:?}"
    );
    assert!(!below.is_empty(), "{second:?}");
    assert!(below.iter().all(|&&(_, x)| x == C + GAP), "{second:?}");
    // The first column's lines are below the image, at its edge.
    assert!(
        line_starts(&words, 0)
            .iter()
            .all(|&(top, x)| top >= 100.0 && x == 0.0)
    );
}

#[test]
fn the_part_of_an_image_in_the_next_column_is_the_images() {
    // The image of the test above: 0 to 240px across, 100px high, over the
    // gap (200 to 220px) and 20px into the second column.
    let doc = doc("height: 300px", &format!("{}{}", image(240), words(120)));
    let img = id(&doc, "#img");
    let hit = |x: f32, y: f32| doc.hit(x, y).map(|hit| hit.node_id);
    // In its own column, in the gap on each side of its middle, and in the
    // next column.
    for x in [100.0, 205.0, 215.0, 235.0] {
        assert_eq!(hit(x, 50.0), Some(img), "at {x}");
    }
    // A word beside it, and the second column's first line below it.
    let word = |x: f32, y: f32| {
        let node = hit(x, y).expect("a hit");
        doc.get_node(node)
            .unwrap()
            .attr(blitz_dom::local_name!("class"))
            == Some("w")
    };
    assert!(word(265.0, 50.0));
    assert!(word(225.0, 110.0));
    assert_ne!(hit(235.0, 110.0), Some(img));
}

#[test]
fn balanced_columns_count_the_lines_an_image_shortens() {
    // A rho strip under a max height of 300px, of 10px words: more than fit
    // the box without columns, so they are laid out in columns as tall as
    // the strip chooses. The lines beside the image hold fewer words, and
    // the columns show all of them: every word is in a column box, none
    // below the box's bottom.
    let doc = doc(
        "max-height: 300px; --rho-column-strip: 0.75",
        &format!("<div class=narrow>{}{}</div>", image(240), words(310)),
    );
    let mc = rect_of(&doc, id(&doc, "#mc"));
    let img = rect_of(&doc, id(&doc, "#img"));
    assert_eq!(img.width, 240.0);
    let words = word_rects(&doc);
    for word in &words {
        assert!(word.bottom() <= mc.bottom(), "{word:?} is below {mc:?}");
        assert!(
            word.x % (C + GAP) + word.width <= C,
            "{word:?} is between columns"
        );
    }
    assert!(words.iter().all(|w| !w.intersects(&img)));
    let second = line_starts(&words, 1);
    assert!(
        second
            .iter()
            .any(|&(top, x)| top < img.bottom() && x == img.right() + GAP)
    );
}

#[test]
fn an_image_wider_than_the_overhang_spans_the_columns() {
    // 1.5 columns: across the page at its 300px, the columns below it.
    let doc = doc("height: 300px", &format!("{}{}", image(300), words(120)));
    let img = rect_of(&doc, id(&doc, "#img"));
    assert_eq!((img.x, img.y, img.width), (0.0, 0.0, 300.0));
    let words = word_rects(&doc);
    // The spanner is at the top of the first page of two columns.
    let first_page = words.iter().filter(|w| w.x < 2.0 * C + GAP);
    assert!(
        first_page.clone().all(|w| w.y >= img.bottom()),
        "words beside a spanner"
    );
    assert!(line_starts(&words, 1).iter().all(|&(_, x)| x == C + GAP));
}

#[test]
fn an_image_narrower_than_its_column_is_left_as_it_is() {
    let doc = doc("height: 300px", &format!("{}{}", image(180), words(120)));
    let img = rect_of(&doc, id(&doc, "#img"));
    assert_eq!(
        (img.x, img.y, img.width, img.height),
        (0.0, 0.0, 180.0, 100.0)
    );
    let second = line_starts(&word_rects(&doc), 1);
    assert!(second.iter().all(|&(_, x)| x == C + GAP), "{second:?}");
}

#[test]
fn an_image_in_the_last_column_is_kept_in_it() {
    // The words fill the first column and the image comes last, in the
    // second column, with nothing after it to hang into: it is as wide as
    // its column, its height scaled with it.
    let doc = doc("height: 300px", &format!("{}{}", words(90), image(240)));
    let img = rect_of(&doc, id(&doc, "#img"));
    assert_eq!(img.x, C + GAP);
    assert_eq!(img.width, C);
    assert!((img.height - 100.0 * C / 240.0).abs() < 0.5, "{img:?}");
}

#[test]
fn without_the_overhang_an_image_is_kept_in_its_column() {
    let doc = doc(
        "height: 300px; --rho-column-overhang: initial",
        &format!("{}{}", image(240), words(120)),
    );
    assert_eq!(rect_of(&doc, id(&doc, "#img")).width, C);
}

/// Checks that the image hangs where it shows, in a column with one after it:
/// no word is under it, the lines beside it in the next column start at its
/// right edge plus the gap, and the others at their column's edge.
fn assert_hangs(doc: &HtmlDocument) {
    let img = rect_of(doc, id(doc, "#img"));
    assert_eq!(img.width, 240.0, "{img:?}");
    let column = (img.x / (C + GAP)) as usize;
    let words = word_rects(doc);
    for word in &words {
        assert!(!word.intersects(&img), "{word:?} is under {img:?}");
    }
    let next_edge = (column + 1) as f64 * (C + GAP);
    let starts = line_starts(&words, column + 1);
    assert!(
        starts.iter().any(|&(top, _)| top < img.bottom()),
        "{starts:?}"
    );
    for (top, x) in starts {
        let beside = top < img.bottom() && top + 20.0 > img.y;
        let expected = if beside { img.right() + GAP } else { next_edge };
        assert_eq!(x, expected, "the line at {top} in {img:?}");
    }
    let hit = doc.hit((next_edge + 10.0) as f32, (img.y + 50.0) as f32);
    assert_eq!(hit.map(|hit| hit.node_id), Some(id(doc, "#img")), "{img:?}");
}

#[test]
fn the_image_hangs_where_it_moves_to_as_the_words_change() {
    // Laid out again after each change: words added after it, lines added
    // before it (which move it down its column, and the lines beside it in
    // the next column with it), and the image narrowed to its column.
    let mut doc = doc_laid_out(
        "height: 300px",
        &format!("{}{}", image(240), words(60)),
        true,
    );
    assert_hangs(&doc);
    let mc = id(&doc, "#mc");
    doc.mutate()
        .set_inner_html(mc, &format!("{}{}", image(240), words(150)));
    doc.resolve(0.0);
    assert_hangs(&doc);
    // Only the words after it change: the image's layout is unchanged.
    let last = *doc.query_selector_all("p").unwrap().last().unwrap();
    doc.mutate()
        .set_inner_html(last, &"<span class=w></span> ".repeat(140));
    doc.resolve(0.0);
    assert_hangs(&doc);
    doc.mutate()
        .set_inner_html(mc, &format!("{}{}{}", words(14), image(240), words(150)));
    doc.resolve(0.0);
    let img = rect_of(&doc, id(&doc, "#img"));
    assert!(img.y > 0.0, "{img:?}");
    assert_hangs(&doc);
    doc.mutate()
        .set_inner_html(mc, &format!("{}{}{}", words(14), image(180), words(150)));
    doc.resolve(0.0);
    let starts = line_starts(&word_rects(&doc), 1);
    assert!(starts.iter().all(|&(_, x)| x == C + GAP), "{starts:?}");
}

/// Where every word, the image and the container show, and the container's
/// column boxes.
fn columns_shown(doc: &HtmlDocument) -> (Vec<Rect>, Rect, Rect, String) {
    let mc = id(doc, "#mc");
    let segments = doc
        .get_node(mc)
        .unwrap()
        .element_data()
        .unwrap()
        .multicol
        .as_deref();
    (
        word_rects(doc),
        rect_of(doc, id(doc, "#img")),
        rect_of(doc, mc),
        format!("{:?}", segments.map(|columns| &columns.segments)),
    )
}

#[test]
fn laid_out_again_after_a_change_the_columns_are_those_of_a_new_layout() {
    // A rho strip with an image hanging from its first column, laid out
    // again after changes that leave most of the flow as it was: the image
    // narrowed into its column and widened back, words streamed into the
    // last paragraph, and the paragraph before the image edited. Each time,
    // everything shows where a new document of the same content shows it.
    let style = "max-height: 300px; --rho-column-strip: 0.5";
    let body = |before: usize, width: u32, last: usize| {
        format!(
            "{}{}{}{}",
            words(before),
            image(width),
            words(150),
            words(last)
        )
    };
    let mut doc = doc_laid_out(style, &body(14, 240, 40), true);
    assert_hangs(&doc);
    let span = |count: usize| "<span class=w></span> ".repeat(count);
    let set_image = |doc: &mut HtmlDocument, width: u32| {
        let img = id(doc, "#img");
        let style = format!("width: {width}px; aspect-ratio: {width} / 100");
        doc.mutate()
            .set_attribute(img, blitz_dom::qual_name!("style"), &style);
    };
    let paragraph = |doc: &HtmlDocument, index: usize| doc.query_selector_all("p").unwrap()[index];
    let check = |doc: &mut HtmlDocument, step: &str, expected: String| {
        doc.resolve(0.0);
        let new = doc_laid_out(style, &expected, false);
        assert_eq!(columns_shown(doc), columns_shown(&new), "after {step}");
    };

    set_image(&mut doc, 180);
    check(&mut doc, "narrowing the image", body(14, 180, 40));
    set_image(&mut doc, 240);
    check(&mut doc, "widening the image", body(14, 240, 40));
    assert_hangs(&doc);
    for last in 41..=46 {
        let p = paragraph(&doc, 3);
        doc.mutate().set_inner_html(p, &span(last));
        check(
            &mut doc,
            &format!("streaming word {last}"),
            body(14, 240, last),
        );
    }
    let p = paragraph(&doc, 0);
    doc.mutate().set_inner_html(p, &span(20));
    check(&mut doc, "editing before the image", body(20, 240, 46));
    assert_hangs(&doc);
}

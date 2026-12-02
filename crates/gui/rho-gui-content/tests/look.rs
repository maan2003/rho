//! The look an island starts from, and the island's own rules over it.

use blitz_dom::{Document as _, DocumentConfig, FontContext};
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_vibey_script::ScriptDocument;
use rho_gui_content::island::island_document;
use rho_gui_content::{Images, IslandLook, MockBlock};

/// Token values unlike any default, so a match can only come from them.
const TOKENS: &str = ":root { --reading-surface: rgb(10, 20, 30); --reading-text: rgb(200, 190, 180); \
    --editor-text: 17px; --row: 30px; }";

fn run(look: &IslandLook, source: &str) -> ScriptDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        ..Default::default()
    };
    let block = MockBlock {
        source: source.to_owned(),
        images: Default::default(),
    };
    let mut document =
        island_document(&block, look, Images::default(), || {}, config).expect("the mock is JSX");
    document.execute_scripts();
    document.poll(None);
    document.inner_mut().resolve(0.0);
    document
}

/// Computed values, as the island's own scripts see them.
fn computed(document: &mut ScriptDocument, selector: &str, properties: &[&str]) -> Vec<String> {
    let reads: Vec<String> = properties
        .iter()
        .map(|property| format!("s.getPropertyValue({property:?})"))
        .collect();
    document.eval(&format!(
        "{{ const s = getComputedStyle(document.querySelector({selector:?})); \
         __blitz_send_message(JSON.stringify([{}])); }}",
        reads.join(", ")
    ));
    document.poll(None);
    let messages = document.take_messages();
    let [json] = messages.as_slice() else {
        panic!("{messages:?} {:?}", document.take_js_errors());
    };
    json.trim_matches(['[', ']'])
        .split("\",\"")
        .map(|value| value.trim_matches('"').replace("\\\"", "\""))
        .collect()
}

fn top_of(document: &ScriptDocument, selector: &str) -> (f32, f32) {
    let doc = document.inner();
    let id = doc.query_selector(selector).unwrap().expect(selector);
    let rect = doc.get_client_bounding_rect(id).unwrap();
    (rect.x as f32, rect.y as f32)
}

#[test]
fn an_island_starts_from_the_tokens_and_the_users_font() {
    let look = IslandLook::new(FontContext::default(), "Reader's \"Sans\"", 350, TOKENS);
    let mut document = run(
        &look,
        r#"export default <p id="p" style="margin: 0">words</p>"#,
    );
    assert_eq!(
        computed(&mut document, "html", &["background-color"]),
        ["rgb(10, 20, 30)"]
    );
    assert_eq!(
        computed(
            &mut document,
            "#p",
            &[
                "color",
                "font-size",
                "line-height",
                "font-weight",
                "font-family"
            ]
        ),
        [
            "rgb(200, 190, 180)",
            "17px",
            "30px",
            "350",
            // A quote in the family cannot end the declaration early.
            "\"Reader's Sans\", Rho Font, sans-serif",
        ]
    );
    // No body margin: the first block sits at the island's corner, and
    // the island is as tall as its one line.
    assert_eq!(top_of(&document, "#p"), (0.0, 0.0));
    let height = document.inner().root_element().final_layout().size.height;
    assert_eq!(height, 30.0);
}

#[test]
fn the_islands_own_rules_win_over_the_look() {
    let look = IslandLook::new(FontContext::default(), "Rho Font", 400, TOKENS);
    let mut document = run(
        &look,
        r#"export default (
             <>
               <style>{`
                 html { background: rgb(255, 255, 255); }
                 body { margin: 8px; color: rgb(1, 2, 3); font: 20px/40px serif; }
               `}</style>
               <p id="p" style="margin: 0">words</p>
             </>
           );"#,
    );
    assert_eq!(
        computed(&mut document, "html", &["background-color"]),
        ["rgb(255, 255, 255)"]
    );
    assert_eq!(
        computed(
            &mut document,
            "#p",
            &["color", "font-size", "line-height", "font-family"]
        ),
        ["rgb(1, 2, 3)", "20px", "40px", "serif"]
    );
    assert_eq!(top_of(&document, "#p"), (8.0, 8.0));
}

/// The window's fonts with one face in them, Rho Font, and no system ones.
fn rho_font_only() -> FontContext {
    use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
    let mut fonts = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        }),
    };
    fonts.collection.register_fonts(
        Blob::new(std::sync::Arc::new(
            include_bytes!("../../rho-gui/assets/fonts/rho-font/RhoFont-Regular.ttf").to_vec(),
        ) as _),
        None,
    );
    fonts
}

fn width_of(document: &ScriptDocument, selector: &str) -> f32 {
    let doc = document.inner();
    let id = doc.query_selector(selector).unwrap().expect(selector);
    doc.get_client_bounding_rect(id).unwrap().width as f32
}

/// `text`'s width in Rho Font at the tokens' editor text size, laid out by
/// parley directly, without Blitz.
fn rho_font_width(text: &str) -> f32 {
    use parley::{FontFamily, Layout, LayoutContext, StyleProperty};
    let mut fonts = rho_font_only();
    let mut layouts: LayoutContext<()> = LayoutContext::new();
    let mut builder = layouts.ranged_builder(&mut fonts, text, 1.0, true);
    builder.push_default(StyleProperty::FontFamily(FontFamily::Source(
        "Rho Font".into(),
    )));
    builder.push_default(StyleProperty::FontSize(17.0));
    let mut layout: Layout<()> = builder.build(text);
    layout.break_all_lines(None);
    layout.width()
}

#[test]
fn an_island_sets_text_in_the_windows_fonts() {
    // The window has Rho Font only. Blitz's own fonts would be the
    // system's, where these widths differ.
    let look = IslandLook::new(rho_font_only(), "Rho Font", 400, TOKENS);
    let document = run(
        &look,
        r#"export default <><span id="narrow">iiiiiiii</span><br /><span id="wide">WWWWWWWW</span></>;"#,
    );
    for (selector, text) in [("#narrow", "iiiiiiii"), ("#wide", "WWWWWWWW")] {
        let (got, want) = (width_of(&document, selector), rho_font_width(text));
        assert!((got - want).abs() < 0.5, "{selector}: {got} != {want}");
    }
}

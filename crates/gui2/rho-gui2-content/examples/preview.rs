//! Writes a static preview of a rendered message: its HTML parts, and in
//! place of each island the island's DOM after its scripts ran, with hint
//! labels drawn over its targets. Open the output with Blitz's
//! `screenshot` example.
//!
//! Usage: `cargo run -p rho-gui2-content --example preview -- <message.md>
//! <out.html>`

use blitz_dom::{Document as _, DocumentConfig};
use blitz_traits::shell::{ColorScheme, Viewport};
use rho_gui2_content::hints::hint_labels;
use rho_gui2_content::island::{island_document, island_targets};
use rho_gui2_content::{Part, render_message};

fn main() {
    let mut args = std::env::args().skip(1);
    let input = args.next().expect("a message file");
    let output = args.next().expect("an output path");
    let source = std::fs::read_to_string(&input).expect("readable message");
    let rendered = render_message(&source);

    let mut html = String::new();
    for part in rendered.parts {
        let block = match part {
            Part::Html(chunk) => {
                html.push_str(&chunk);
                continue;
            }
            Part::Island(block) => block,
        };
        let config = DocumentConfig {
            viewport: Some(Viewport::new(720, 400, 1.0, ColorScheme::Dark)),
            ..Default::default()
        };
        let mut document = island_document(&block, config);
        document.execute_scripts();
        document.poll(None);
        document.inner_mut().resolve(0.0);
        let targets = island_targets(&document);
        let weights: Vec<f64> = targets
            .iter()
            .map(|target| f64::from(target.rect.width * target.rect.height))
            .collect();
        let labels: String = targets
            .iter()
            .zip(hint_labels(&weights))
            .map(|(target, label)| {
                format!(
                    "<span class=\"hint\" style=\"left:{}px;top:{}px\">{label}</span>",
                    target.rect.x, target.rect.y
                )
            })
            .collect();
        document.eval("__blitz_send_message(document.body.innerHTML)");
        let body = document.take_messages().pop().expect("the island's body");
        for error in document.take_js_errors() {
            eprintln!("island: {error}");
        }
        html.push_str(&format!(
            "<div class=\"rho-island\">{}{labels}</div>",
            strip_scripts(&body)
        ));
    }

    let fonts = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../rho-gui/assets/fonts/rho-font"
    );
    let page = format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><style>
@font-face {{ font-family: "Rho Font"; src: url("file://{fonts}/RhoFont-Regular.ttf"); }}
body {{ margin: 0; padding: 24px 32px; background: #1f241e; color: #b5b0a5;
       font: 15.5px/24px "Rho Font", sans-serif; }}
h2 {{ font-size: 15.5px; color: #c9c4b8; }}
a {{ color: #8fb7d9; }}
code, pre {{ font-family: "Rho Font", monospace; }}
pre {{ background: #262c25; padding: 8px 10px; }}
table {{ border-collapse: collapse; }}
td, th {{ border: 1px solid #3a4238; padding: 2px 8px; }}
.rho-island {{ position: relative; border: 1px dashed #4b5548; margin: 12px 0; }}
.hint {{ position: absolute; background: #e3b341; color: #1f241e; font-size: 12px;
         line-height: 14px; padding: 0 3px; }}
</style></head><body><article class="rho-message">{html}</article></body></html>"#
    );
    std::fs::write(&output, page).expect("writable output");
}

/// The preview is static: the island's scripts already ran.
fn strip_scripts(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find("<script") {
        out.push_str(&rest[..start]);
        match rest[start..].find("</script>") {
            Some(end) => rest = &rest[start + end + "</script>".len()..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

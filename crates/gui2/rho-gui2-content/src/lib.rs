//! One message's source text as HTML for rho-gui2.
//!
//! A message is Markdown. Its prose becomes HTML with every raw HTML tag
//! escaped, because message text is untrusted: agents, Slack and model
//! output all reach this function. A fenced ```` ```html ```` block is
//! more than code: it becomes an [`Island`]. The page leaves a placeholder
//! and the app runs the block in a document of its own ([`island`]
//! explains the sandbox and the keys).

use std::fmt::Write as _;

use comrak::html::ChildRendering;
use comrak::nodes::NodeValue;
use comrak::{Arena, Options, create_formatter, parse_document};

pub mod hints;
pub mod island;

pub use island::{HintAction, Island, IslandHint, activate_hint, island_document, island_hints};

/// A message rendered for the thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    /// An HTML fragment: one `<article class="rho-message">`. It holds no
    /// scripts and no raw HTML from the source.
    pub html: String,
    /// The message's `html` blocks in source order. Island `i` belongs in
    /// the placeholder element whose [`ISLAND_ATTRIBUTE`] is `i`.
    pub islands: Vec<Island>,
}

/// The attribute that marks an island's placeholder in [`Rendered::html`];
/// its value is the island's index in [`Rendered::islands`].
pub const ISLAND_ATTRIBUTE: &str = "data-rho-island";

/// Renders one message's source text.
pub fn render_message(source: &str) -> Rendered {
    let arena = Arena::new();
    let options = markdown_options();
    let root = parse_document(&arena, source, &options);
    let mut body = String::new();
    let islands = MessageFormatter::format_document(root, &options, &mut body, Vec::new())
        .expect("formatting into a String cannot fail");
    Rendered {
        html: format!("<article class=\"rho-message\">\n{body}</article>\n"),
        islands,
    }
}

/// CommonMark with the GitHub extensions agents write: tables,
/// strikethrough, task lists, footnotes and bare-URL autolinks.
fn markdown_options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.autolink = true;
    // Raw HTML in the source is shown as text, never parsed as markup.
    options.render.escape = true;
    // Keep comrak's default of dropping `javascript:`, `vbscript:`,
    // `file:` and non-image `data:` link targets.
    options.render.r#unsafe = false;
    options
}

/// The first word of a fenced block's info string names its language.
fn block_language(info: &str) -> &str {
    info.split_whitespace().next().unwrap_or("")
}

create_formatter!(MessageFormatter<Vec<Island>>, {
    NodeValue::CodeBlock(ref block) => |context, node, entering| {
        if entering && block.fenced && block_language(&block.info) == "html" {
            context.cr()?;
            let index = context.user.len();
            context.user.push(Island { source: block.literal.clone() });
            writeln!(context, "<div class=\"rho-island\" {ISLAND_ATTRIBUTE}=\"{index}\"></div>")?;
            return Ok(ChildRendering::Skip);
        }
        return comrak::html::format_node_default(context, node, entering);
    },
});

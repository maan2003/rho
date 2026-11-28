//! One message's source text as HTML for rho-gui.
//!
//! A message is Markdown. Its prose becomes HTML with every raw HTML tag
//! escaped, because message text is untrusted: agents, Slack and model
//! output all reach this function. A fenced ```` ```html ```` block at
//! the top level of the message is more than code: it becomes an island,
//! run in a document of its own on a thread of its own ([`island`]
//! explains the sandbox and the keys). An `html` block nested in a list or
//! a quote stays code, since a part of the message cannot sit inside
//! another.

use std::fmt::Write as _;

use comrak::html::ChildRendering;
use comrak::nodes::NodeValue;
use comrak::{Arena, Options, create_formatter, parse_document};

pub mod hints;
pub mod island;

/// How a message's words read: the rules for [`render_message`]'s HTML,
/// inside an element of class `rho-message`, in the frame's tokens.
pub const CSS: &str = include_str!("message.css");

pub use island::{
    HtmlBlock, Island, IslandHandle, IslandLook, IslandTarget, TargetAction, use_island,
};

/// A message rendered for the thread: its parts in order.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// An HTML fragment of whole blocks. It holds no scripts and no raw
    /// HTML from the source.
    Html(String),
    /// An `html` block, to run as an [`Island`].
    Island(HtmlBlock),
}

/// Where an island splits the formatter's output. The source cannot
/// produce it: every `<` from the source is escaped.
const SPLIT: &str = "<!--rho-island-->";

/// Renders one message's source text.
pub fn render_message(source: &str) -> Rendered {
    let arena = Arena::new();
    let options = markdown_options();
    let root = parse_document(&arena, source, &options);
    // An image would load its URL from the network when the thread draws
    // it, at the request of whoever wrote the message. It shows as a link
    // to that URL instead, its alt text as the link's words.
    for node in root.descendants() {
        let mut data = node.data_mut();
        if let NodeValue::Image(link) = &data.value {
            data.value = NodeValue::Link(link.clone());
        }
    }
    let mut html = String::new();
    let blocks = MessageFormatter::format_document(root, &options, &mut html, Vec::new())
        .expect("formatting into a String cannot fail");
    let mut blocks = blocks.into_iter();
    let mut parts = Vec::new();
    for (index, chunk) in html.split(SPLIT).enumerate() {
        let chunk = if index > 0 {
            let block = blocks.next().expect("one block per split");
            parts.push(Part::Island(block));
            // The block after an island starts on a line of its own.
            chunk.strip_prefix('\n').unwrap_or(chunk)
        } else {
            chunk
        };
        if !chunk.trim().is_empty() {
            parts.push(Part::Html(chunk.to_owned()));
        }
    }
    Rendered { parts }
}

/// CommonMark with the GitHub extensions agents write: tables,
/// strikethrough, footnotes and bare-URL autolinks. A task list item
/// keeps its `[x]` as text, and every line of the source stays a line, as
/// the thread has always shown a message's Markdown.
fn markdown_options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.footnotes = true;
    options.extension.autolink = true;
    options.render.hardbreaks = true;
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

create_formatter!(MessageFormatter<Vec<HtmlBlock>>, {
    NodeValue::CodeBlock(ref block) => |context, node, entering| {
        let top_level = node
            .parent()
            .is_some_and(|parent| matches!(parent.data().value, NodeValue::Document));
        if entering && top_level && block.fenced && block_language(&block.info) == "html" {
            context.user.push(HtmlBlock { source: block.literal.clone() });
            context.write_str(SPLIT)?;
            return Ok(ChildRendering::Skip);
        }
        return comrak::html::format_node_default(context, node, entering);
    },
});

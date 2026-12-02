//! One message's source text as HTML for rho-gui.
//!
//! A message is Markdown. Its prose becomes HTML with every raw HTML tag
//! escaped, because message text is untrusted: agents, Slack and model
//! output all reach this function. In an agent's message, a fenced
//! ```` ```jsx ```` block at the top level is more than code: it is a mock,
//! run as an island in a document of its own on a thread of its own
//! ([`island`] explains the sandbox and the keys). A `jsx` block nested
//! in a list or a quote stays code, since a part of the message cannot sit
//! inside another, and so does every `jsx` block of a message no agent
//! wrote, such as one the user pasted ([`Fences`]). Every other fence,
//! `html` among them, is code.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use comrak::nodes::{AstNode, NodeValue};
use comrak::{Arena, Options, create_formatter, parse_document};
use rho_chat::markdown::MOCK_LANGUAGE;

pub mod hints;
pub mod images;
pub mod island;
pub mod pick;

/// How a message's words read: the rules for [`render_message`]'s HTML,
/// inside an element of class `rho-message`, in the frame's tokens.
pub const CSS: &str = include_str!("message.css");

pub use images::{AgentImage, AgentMessage, Attached, Images, MessageImages, ReadImage};
pub use island::{
    Island, IslandHandle, IslandKey, IslandLook, IslandTarget, MockBlock, MockCause, MockPayload,
    Said, TargetAction, island_key, use_island,
};
pub use pick::{LinkHost, PICK, PageLabel, PagePick, Picker, ShownLabel, use_picker};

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
    /// A `jsx` block, to run as an [`Island`].
    Island(MockBlock),
}

/// What a message's top-level `jsx` blocks are, by who wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fences {
    /// An agent's message: each runs as an island (`chat.Mock`).
    Islands,
    /// Anyone else's, the user's own included: each shows as code. What
    /// the user pasted may be anyone's markup, and none of it runs.
    Code,
}

/// Where an island splits the formatter's output. The source cannot
/// produce it: every `<` from the source is escaped.
const SPLIT: &str = "<!--rho-island-->";

/// Renders one message's source text, with the `images` it shows, its
/// `jsx` blocks as `fences` says.
pub fn render_message(source: &str, images: &MessageImages, fences: Fences) -> Rendered {
    let arena = Arena::new();
    let mut options = markdown_options();
    let root = parse_document(&arena, source, &options);
    // An image the message attached draws from its bytes, and one an
    // agent's message names by path from the file its host reads
    // ([`images`]). Any other would load its URL from the network when
    // the thread draws it, at the request of whoever wrote the message.
    // It shows as a link to that URL instead, its alt text as the link's
    // words.
    let mut srcs: HashMap<String, String> = HashMap::new();
    for node in root.descendants() {
        let mut data = node.data_mut();
        if let NodeValue::Image(link) = &data.value {
            match images.src(&link.url) {
                Some(src) => {
                    srcs.insert(link.url.clone(), src);
                }
                None => data.value = NodeValue::Link(link.clone()),
            }
        }
    }
    options.extension.image_url_rewriter = Some(Arc::new(move |name: &str| {
        srcs.get(name).cloned().expect("every image left draws")
    }));
    // Blocks written on consecutive lines read together, with no blank
    // row between them, as the thread has always shown a message.
    let containers: Vec<_> = root
        .descendants()
        .filter(|node| {
            matches!(
                node.data().value,
                NodeValue::Document | NodeValue::BlockQuote
            )
        })
        .collect();
    for container in containers {
        join_runs(&arena, container, fences);
    }
    // A quote mostly repeats lines the reader has already read: one of
    // more than a line shows folded to its first line and an ellipsis,
    // with the whole quote beside it for the thread to open.
    let quotes: Vec<_> = root
        .descendants()
        .filter(|node| {
            let position = node.data().sourcepos;
            matches!(node.data().value, NodeValue::BlockQuote)
                && position.end.line > position.start.line
                && !node
                    .ancestors()
                    .skip(1)
                    .any(|above| matches!(above.data().value, NodeValue::BlockQuote))
        })
        .collect();
    for quote in quotes {
        both_forms(&arena, quote);
    }
    let mut html = String::new();
    // Each island leaves the split in its place, to cut the HTML at.
    let islands: Vec<_> = root
        .descendants()
        .filter(|node| is_island(node, fences))
        .collect();
    let mut blocks = Vec::new();
    for island in islands {
        let mut data = island.data_mut();
        if let NodeValue::CodeBlock(block) = &data.value {
            blocks.push(MockBlock {
                source: block.literal.clone(),
                images: images.clone(),
            });
        }
        data.value = NodeValue::Raw(SPLIT.to_owned());
    }
    MessageFormatter::format_document(root, &options, &mut html)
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

/// Wraps each run of `container`'s blocks that follow one another on
/// consecutive source lines in `div.rho-run`. An island is never in a run:
/// the HTML splits around it.
fn join_runs<'a>(arena: &'a Arena<'a>, container: &'a AstNode<'a>, fences: Fences) {
    let raw = |html: &str| arena.alloc(NodeValue::Raw(html.to_owned()).into());
    let blocks: Vec<_> = container.children().collect();
    let joined = |above: &AstNode<'_>, below: &AstNode<'_>| {
        below.data().sourcepos.start.line == above.data().sourcepos.end.line + 1
            && !is_island(above, fences)
            && !is_island(below, fences)
    };
    let mut first = 0;
    while first < blocks.len() {
        let mut last = first;
        while last + 1 < blocks.len() && joined(blocks[last], blocks[last + 1]) {
            last += 1;
        }
        if last > first {
            blocks[first].insert_before(raw(r#"<div class="rho-run">"#));
            blocks[last].insert_after(raw("</div>\n"));
        }
        first = last + 1;
    }
}

/// Whether `node` is a `jsx` fence the message runs as an island: one
/// at the top level of a message whose fences run.
fn is_island(node: &AstNode<'_>, fences: Fences) -> bool {
    if fences == Fences::Code {
        return false;
    }
    let top_level = node
        .parent()
        .is_some_and(|parent| matches!(parent.data().value, NodeValue::Document));
    match &node.data().value {
        NodeValue::CodeBlock(block) => {
            top_level && block.fenced && block_language(&block.info) == MOCK_LANGUAGE
        }
        _ => false,
    }
}

/// Puts a quote in both forms its thread shows: folded, then whole.
/// The class `open` on `rho-quote` picks the whole one (see
/// `message.css`).
fn both_forms<'a>(arena: &'a Arena<'a>, quote: &'a AstNode<'a>) {
    let raw = |html: &str| arena.alloc(NodeValue::Raw(html.to_owned()).into());
    let folded = deep_copy(arena, quote);
    fold(arena, folded);
    quote.insert_before(raw(
        r#"<div class="rho-quote"><div class="rho-quote-folded">"#,
    ));
    quote.insert_before(folded);
    quote.insert_before(raw(r#"</div><div class="rho-quote-whole">"#));
    quote.insert_after(raw("</div></div>\n"));
}

fn deep_copy<'a>(arena: &'a Arena<'a>, node: &'a AstNode<'a>) -> &'a AstNode<'a> {
    let copy = arena.alloc(node.data().clone().into());
    for child in node.children() {
        copy.append(deep_copy(arena, child));
    }
    copy
}

/// Leaves a quote with only its first line, then ` …`.
fn fold<'a>(arena: &'a Arena<'a>, quote: &'a AstNode<'a>) {
    // Down the first block of each container to the line it starts with.
    let mut node = quote;
    while let Some(first) = node.first_child() {
        while let Some(next) = first.next_sibling() {
            next.detach();
        }
        node = first;
        let mut data = node.data_mut();
        if data.value.contains_inlines() {
            drop(data);
            let line_break = node.children().find(|inline| {
                matches!(
                    inline.data().value,
                    NodeValue::SoftBreak | NodeValue::LineBreak
                )
            });
            if let Some(line_break) = line_break {
                while let Some(next) = line_break.next_sibling() {
                    next.detach();
                }
                line_break.detach();
            }
            node.append(arena.alloc(NodeValue::Text(" …".into()).into()));
            return;
        }
        if let NodeValue::CodeBlock(block) = &mut data.value {
            let first_line = block.literal.lines().next().unwrap_or_default();
            block.literal = format!("{first_line} …\n");
            return;
        }
    }
}

/// A message's Markdown ([`rho_chat::markdown::options`]). A task list
/// item keeps its `[x]` as text, and every line of the source stays a
/// line, as the thread has always shown a message's Markdown.
fn markdown_options() -> Options<'static> {
    let mut options = rho_chat::markdown::options();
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

create_formatter!(MessageFormatter, {
    // Copied, an attached image is its Markdown again (the reader's
    // `data-copy`), as its alt text was when it showed as a link.
    NodeValue::Image(ref link) => |context, node, entering| {
        if !entering {
            context.write_str("\" data-copy=\"")?;
            context.escape(&image_markdown(&plain_text(node), &link.url))?;
        }
        return comrak::html::format_node_default(context, node, entering);
    },
});

/// The words of `node`'s inlines, as an image's alt text has them.
fn plain_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut text = String::new();
    for inline in node.descendants() {
        match &inline.data().value {
            NodeValue::Text(words) => text.push_str(words),
            NodeValue::Code(code) => text.push_str(&code.literal),
            NodeValue::SoftBreak | NodeValue::LineBreak => text.push(' '),
            _ => {}
        }
    }
    text
}

/// `![alt](name)`, written so it reads back as the same image.
fn image_markdown(alt: &str, name: &str) -> String {
    let mut markdown = String::from("![");
    for c in alt.chars() {
        if matches!(c, '[' | ']' | '\\') {
            markdown.push('\\');
        }
        markdown.push(c);
    }
    markdown.push_str("](");
    if name.contains(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>')) {
        markdown.push('<');
        markdown.push_str(name);
        markdown.push('>');
    } else {
        markdown.push_str(name);
    }
    markdown.push(')');
    markdown
}

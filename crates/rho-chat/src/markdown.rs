//! A message's words are Markdown. The host's agents and every client
//! read them with the same [`options`], so an image the agent attached
//! ([`rho_agent_types::ContentPart::Image`]'s `name`) is the image the
//! client finds in the words.

use comrak::nodes::NodeValue;
use comrak::{Arena, Options, parse_document};

/// The Markdown a message is written in: CommonMark with tables,
/// strikethrough, footnotes and autolinks. Rendering options are the
/// client's own.
pub fn options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.footnotes = true;
    options.extension.autolink = true;
    options
}

/// The target of each image in `text`, in order and once each, as the
/// Markdown reads it: escapes resolved, and the angle brackets of
/// `![a](<my chart.png>)` gone. An image in code is code, not an image.
pub fn image_targets(text: &str) -> Vec<String> {
    let arena = Arena::new();
    let root = parse_document(&arena, text, &options());
    let mut targets: Vec<String> = Vec::new();
    for node in root.descendants() {
        if let NodeValue::Image(link) = &node.data().value
            && !targets.contains(&link.url)
        {
            targets.push(link.url.clone());
        }
    }
    targets
}

/// The fence language of a `chat.Mock`: its block is JSX.
pub const MOCK_LANGUAGE: &str = "jsx";

/// Whether `text` holds a `chat.Mock` island: a fenced `jsx` block at the
/// top level of the message, as every client runs one. A block nested in
/// a list or a quote stays code, and so does every other fence.
pub fn has_island(text: &str) -> bool {
    let arena = Arena::new();
    let root = parse_document(&arena, text, &options());
    root.children().any(|node| match &node.data().value {
        NodeValue::CodeBlock(block) => {
            block.fenced && block.info.split_whitespace().next() == Some(MOCK_LANGUAGE)
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::{has_island, image_targets};

    #[test]
    fn an_island_is_a_top_level_jsx_fence() {
        assert!(has_island(
            "Pick one:\n\n```jsx\nexport default () => <button>a</button>\n```\n"
        ));
        assert!(has_island("~~~jsx lang\n<p>x</p>\n~~~"));
        for not in [
            "no island here <button>a</button>",
            "```js\nrho.send(1)\n```",
            "```html\n<button>a</button>\n```",
            "- item\n\n  ```jsx\n  <b>nested</b>\n  ```",
            "> ```jsx\n> <b>quoted</b>\n> ```",
            "    <b>indented code</b>",
            "`html` inline",
        ] {
            assert!(!has_island(not), "{not:?}");
        }
    }

    #[test]
    fn an_image_is_named_by_its_target_as_markdown_reads_it() {
        let text = "Before ![a](/tmp/a.png) and ![b](<out/my chart.png>).\n\n\
                    - ![c](c\\_d.png)\n\n\
                    > ![again](/tmp/a.png) ![web](https://example.com/x.png)";
        assert_eq!(
            image_targets(text),
            [
                "/tmp/a.png",
                "out/my chart.png",
                "c_d.png",
                "https://example.com/x.png"
            ]
        );
    }

    #[test]
    fn an_image_in_code_is_not_an_image() {
        let text =
            "`![a](a.png)`\n\n```\n![b](b.png)\n```\n\n    ![c](c.png)\n\n[![d](d.png)](e.png)";
        assert_eq!(image_targets(text), ["d.png"]);
    }
}

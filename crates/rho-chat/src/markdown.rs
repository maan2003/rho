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

#[cfg(test)]
mod tests {
    use super::image_targets;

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

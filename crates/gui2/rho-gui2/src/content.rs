//! A message's words as HTML. `rho-gui2-content` renders Markdown,
//! `typst` and `html` blocks; until it lands, the words are shown as
//! written, escaped, in a preformatted block. Swap [`render_message`]'s
//! body for that crate's and nothing else changes.

/// A message ready for the document: `html` goes in as the message
/// body's inner HTML.
pub struct Rendered {
    pub html: String,
}

/// Everything shown is untrusted: escaping is what keeps an agent's words
/// from becoming markup.
pub fn render_message(source: &str) -> Rendered {
    let mut html = String::with_capacity(source.len() + 32);
    html.push_str("<pre class=\"words\">");
    for c in source.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            c => html.push(c),
        }
    }
    html.push_str("</pre>");
    Rendered { html }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_in_a_message_stays_words() {
        assert_eq!(
            render_message("<script>a & 'b'</script>\n\"c\"").html,
            "<pre class=\"words\">&lt;script&gt;a &amp; &#39;b&#39;&lt;/script&gt;\n&quot;c&quot;</pre>"
        );
    }
}

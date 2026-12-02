use rho_gui_content::{Attached, Fences, MessageImages, MockBlock, Part, render_message};

/// The message's HTML parts joined, and its islands.
fn render(source: &str) -> (String, Vec<MockBlock>) {
    render_with(source, &[])
}

fn render_with(source: &str, attached: &[Attached]) -> (String, Vec<MockBlock>) {
    let mut html = String::new();
    let mut islands = Vec::new();
    let images = MessageImages {
        attached: attached.to_vec(),
        agent: None,
    };
    for part in render_message(source, &images, Fences::Islands).parts {
        match part {
            Part::Html(chunk) => html.push_str(&chunk),
            Part::Island(block) => islands.push(block),
        }
    }
    (html, islands)
}

#[test]
fn raw_html_in_prose_is_shown_as_text() {
    let (html, islands) = render(
        "Hi <img src=x onerror=alert(1)> there\n\n<script>alert(2)</script>\n\n<div onclick=\"x()\">block</div>\n",
    );
    assert!(!html.contains("<img"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("<div onclick"), "{html}");
    assert!(
        html.contains("&lt;img src=x onerror=alert(1)&gt;"),
        "{html}"
    );
    assert!(
        html.contains("&lt;script&gt;alert(2)&lt;/script&gt;"),
        "{html}"
    );
    assert!(islands.is_empty());
}

#[test]
fn dangerous_link_targets_are_dropped() {
    let (html, _) = render(
        "[a](javascript:alert(1)) [b](file:///etc/passwd) [c](https://rho.example/x) <javascript:alert(3)>\n",
    );
    assert!(!html.contains("href=\"javascript"), "{html}");
    assert!(!html.contains("href=\"file"), "{html}");
    assert_eq!(html.matches("<a href=\"\">").count(), 3, "{html}");
    assert!(
        html.contains("<a href=\"https://rho.example/x\">c</a>"),
        "{html}"
    );
}

#[test]
fn gfm_that_agents_write_renders() {
    let (html, _) = render(
        "| a | b |\n|---|---|\n| 1 | 2 |\n\n~~old~~ see https://rho.example/run\n\n- [x] done\n- [ ] todo\n",
    );
    assert!(html.contains("<table>"), "{html}");
    assert!(html.contains("<td>2</td>"), "{html}");
    assert!(html.contains("<del>old</del>"), "{html}");
    assert!(
        html.contains("<a href=\"https://rho.example/run\">https://rho.example/run</a>"),
        "{html}"
    );
    // A task item keeps its box as text, as the thread always showed it:
    // no form control in a message.
    assert!(html.contains("<li>[x] done</li>"), "{html}");
    assert!(!html.contains("<input"), "{html}");
}

#[test]
fn every_source_line_stays_a_line() {
    let (html, _) = render("one\ntwo\n\n- asked\n  again\n");
    assert!(html.contains("<p>one<br />\ntwo</p>"), "{html}");
    assert!(html.contains("<li>asked<br />\nagain</li>"), "{html}");
}

#[test]
fn an_image_is_a_link_to_its_url_and_loads_nothing() {
    let (html, _) = render(
        "See ![the *chart*](https://rho.example/c.png \"t\") and ![x](javascript:alert(1)).\n",
    );
    assert!(!html.contains("<img"), "{html}");
    assert!(
        html.contains("<a href=\"https://rho.example/c.png\" title=\"t\">the <em>chart</em></a>"),
        "{html}"
    );
    assert!(html.contains("<a href=\"\">x</a>"), "{html}");
}

#[test]
fn an_attached_image_draws_from_its_bytes_by_its_exact_name() {
    let attached = [
        Attached::new("out/chart.png".to_owned(), "host/7/9/1"),
        Attached::new("https://rho.example/c.png".to_owned(), "host/7/9/2"),
        Attached::new("my (chart).png".to_owned(), "host/7/9/3"),
    ];
    let (html, _) = render_with(
        "![the *chart*](out/chart.png \"t\") ![same](./out/chart.png) `![code](out/chart.png)`\n\n\
         ![web](https://rho.example/c.png) ![other](other.png) ![a [b] `c`](<my (chart).png>)\n",
        &attached,
    );
    // Copied, it is its Markdown again (`data-copy`).
    assert!(
        html.contains(
            r#"<img src="rho-image:host/7/9/1" alt="the chart" data-copy="![the chart](out/chart.png)" title="t" />"#
        ),
        "{html}"
    );
    assert!(
        html.contains(
            r#"<img src="rho-image:host/7/9/3" alt="a [b] c" data-copy="![a \[b\] c](&lt;my (chart).png&gt;)" />"#
        ),
        "{html}"
    );
    // The copy reads back as the image it is.
    assert_eq!(
        rho_chat::markdown::image_targets("![a \\[b\\] c](<my (chart).png>)"),
        ["my (chart).png"]
    );
    // The same file by another spelling is not the name the agent wrote.
    assert!(
        html.contains(r#"<a href="./out/chart.png">same</a>"#),
        "{html}"
    );
    assert!(
        html.contains("<code>![code](out/chart.png)</code>"),
        "{html}"
    );
    // A name is matched as written, a URL too: the host attached bytes
    // for it, and the window still loads nothing from the address.
    assert!(
        html.contains(
            r#"<img src="rho-image:host/7/9/2" alt="web" data-copy="![web](https://rho.example/c.png)" />"#
        ),
        "{html}"
    );
    assert!(html.contains(r#"<a href="other.png">other</a>"#), "{html}");
    assert_eq!(html.matches("<img").count(), 3, "{html}");
}

#[test]
fn top_level_jsx_fences_become_island_parts_in_order() {
    let source = "Before\n\n```jsx\nexport default () => <button onClick={go}>one</button>;\n```\n\nMiddle\n\n```jsx title\nexport default <p>two &amp; more</p>;\n```\n```jsx\nrender(<i>three</i>, document.body);\n```\n";
    let parts = render_message(source, &MessageImages::default(), Fences::Islands).parts;
    let block = |source: &str| {
        Part::Island(MockBlock {
            source: source.to_owned(),
            images: MessageImages::default(),
        })
    };
    assert_eq!(
        parts,
        vec![
            Part::Html("<p>Before</p>\n".to_owned()),
            block("export default () => <button onClick={go}>one</button>;\n"),
            Part::Html("<p>Middle</p>\n".to_owned()),
            block("export default <p>two &amp; more</p>;\n"),
            block("render(<i>three</i>, document.body);\n"),
        ]
    );
}

/// An `html` fence is code like any other language's, from an agent too:
/// only `jsx` runs.
#[test]
fn an_html_fence_is_code() {
    let (html, islands) =
        render("```html\n<button onclick=\"go()\">one</button>\n<script>go()</script>\n```\n");
    assert!(islands.is_empty(), "{islands:?}");
    assert!(html.contains(r#"<code class="language-html">"#), "{html}");
    assert!(html.contains("&lt;script&gt;go()&lt;/script&gt;"), "{html}");
    assert!(!html.contains("<script"), "{html}");
}

/// A message no agent wrote, such as the user's own with a mock pasted
/// into it, runs none of its `jsx` blocks: each is code, as any other
/// fence, and the message reads as one run as it was written.
#[test]
fn a_message_whose_fences_are_code_runs_no_island() {
    let source = "Pasted:\n```jsx\nrho.send(<script>1</script>)\n```\nend\n";
    let parts = render_message(source, &MessageImages::default(), Fences::Code).parts;
    let [Part::Html(html)] = parts.as_slice() else {
        panic!("one part of HTML expected: {parts:?}");
    };
    assert!(
        html.contains("rho.send(&lt;script&gt;1&lt;/script&gt;)"),
        "{html}"
    );
    assert!(html.contains(r#"<code class="language-jsx">"#), "{html}");
    assert!(!html.contains("<script"), "{html}");
    assert!(html.starts_with(r#"<div class="rho-run">"#), "{html}");
    // The same words from an agent hold an island.
    let agents = render_message(source, &MessageImages::default(), Fences::Islands).parts;
    assert!(agents.iter().any(|part| matches!(part, Part::Island(_))));
}

#[test]
fn a_jsx_fence_inside_a_list_or_quote_stays_code() {
    let (html, islands) =
        render("- item\n\n  ```jsx\n  <b>x</b>\n  ```\n\n> ```jsx\n> <i>y</i>\n> ```\n");
    assert!(islands.is_empty(), "{islands:?}");
    assert!(html.contains("&lt;b&gt;x&lt;/b&gt;"), "{html}");
    assert!(html.contains("&lt;i&gt;y&lt;/i&gt;"), "{html}");
    assert!(
        html.contains("</ul>") && html.contains("</blockquote>"),
        "{html}"
    );
}

#[test]
fn source_text_cannot_forge_an_island_split() {
    let (html, islands) =
        render("a <!--rho-island--> b\n\n<!--rho-island-->\n\n`<!--rho-island-->`\n");
    assert!(islands.is_empty());
    assert_eq!(html.matches("&lt;!--rho-island--&gt;").count(), 3, "{html}");
}

#[test]
fn other_fences_stay_escaped_code() {
    let (html, islands) =
        render("```typst\n#let x = <y>\n```\n\n```jsxx\n<b>no</b>\n```\n\n    <i>indented</i>\n");
    assert!(islands.is_empty(), "{islands:?}");
    assert!(
        html.contains("<pre><code class=\"language-typst\">#let x = &lt;y&gt;\n</code></pre>"),
        "{html}"
    );
    assert!(html.contains("&lt;b&gt;no&lt;/b&gt;"), "{html}");
    assert!(html.contains("&lt;i&gt;indented&lt;/i&gt;"), "{html}");
}

#[test]
fn a_quote_comes_folded_to_its_first_line_and_whole() {
    let (html, _) = render("> one *two*\n> three\n>\n> four\n\nafter\n\n> alone\n");
    assert_eq!(
        html,
        "<div class=\"rho-quote\"><div class=\"rho-quote-folded\">\n\
         <blockquote>\n<p>one <em>two</em> …</p>\n</blockquote>\n\
         </div><div class=\"rho-quote-whole\">\n\
         <blockquote>\n<p>one <em>two</em><br />\nthree</p>\n<p>four</p>\n</blockquote>\n\
         </div></div>\n\
         <p>after</p>\n\
         <blockquote>\n<p>alone</p>\n</blockquote>\n"
    );
    // A quote that opens with a list or a quote folds to that first line.
    let folded = |source: &str| {
        let (html, _) = render(source);
        let start = html.find("<div class=\"rho-quote-folded\">").expect(&html);
        let end = html.find("</div>").unwrap();
        html[start..end].to_owned()
    };
    assert_eq!(
        folded("> - a\n> - b\n"),
        "<div class=\"rho-quote-folded\">\n<blockquote>\n<ul>\n<li>a …</li>\n</ul>\n</blockquote>\n"
    );
    assert_eq!(
        folded("> > a\n> > b\n> c\n"),
        "<div class=\"rho-quote-folded\">\n<blockquote>\n<blockquote>\n<p>a …</p>\n</blockquote>\n</blockquote>\n"
    );
}

#[test]
fn blocks_written_together_are_one_run_and_an_island_breaks_it() {
    let (html, _) = render("## proof\nThe last command exited:\n\nrho-ok\n\nIntro:\n- a\n- b\n");
    assert_eq!(
        html,
        "<div class=\"rho-run\">\n<h2>proof</h2>\n<p>The last command exited:</p>\n</div>\n\
         <p>rho-ok</p>\n\
         <div class=\"rho-run\">\n<p>Intro:</p>\n<ul>\n<li>a</li>\n<li>b</li>\n</ul>\n</div>\n"
    );
    // A run inside a quote too.
    let (html, _) = render("> ## head\n> text\n");
    assert!(
        html.contains("<div class=\"rho-run\">\n<h2>head</h2>\n<p>text</p>\n</div>"),
        "{html}"
    );
    // The island splits the message; no run reaches across it.
    let (html, islands) = render("before\n```jsx\nexport default <b>x</b>;\n```\nafter\n");
    assert_eq!(islands.len(), 1);
    assert!(!html.contains("rho-run"), "{html}");
}

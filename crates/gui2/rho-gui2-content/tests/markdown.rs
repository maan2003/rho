use rho_gui2_content::{ISLAND_ATTRIBUTE, Island, render_message};

#[test]
fn raw_html_in_prose_is_shown_as_text() {
    let rendered = render_message(
        "Hi <img src=x onerror=alert(1)> there\n\n<script>alert(2)</script>\n\n<div onclick=\"x()\">block</div>\n",
    );
    let html = &rendered.html;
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
    assert!(rendered.islands.is_empty());
}

#[test]
fn dangerous_link_targets_are_dropped() {
    let html = render_message(
        "[a](javascript:alert(1)) [b](file:///etc/passwd) [c](https://rho.example/x) <javascript:alert(3)>\n",
    )
    .html;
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
    let html = render_message(
        "| a | b |\n|---|---|\n| 1 | 2 |\n\n~~old~~ see https://rho.example/run\n\n- [x] done\n- [ ] todo\n",
    )
    .html;
    assert!(html.contains("<table>"), "{html}");
    assert!(html.contains("<td>2</td>"), "{html}");
    assert!(html.contains("<del>old</del>"), "{html}");
    assert!(
        html.contains("<a href=\"https://rho.example/run\">https://rho.example/run</a>"),
        "{html}"
    );
    assert!(html.contains("type=\"checkbox\""), "{html}");
}

#[test]
fn html_fences_become_islands_in_order_and_leave_only_placeholders() {
    let source = "Before\n\n```html\n<button onclick=\"go()\">one</button>\n<script>go = () => 1</script>\n```\n\nMiddle\n\n```html title\n<p>two &amp; more</p>\n```\n";
    let rendered = render_message(source);
    assert_eq!(
        rendered.islands,
        vec![
            Island {
                source: "<button onclick=\"go()\">one</button>\n<script>go = () => 1</script>\n"
                    .to_owned()
            },
            Island {
                source: "<p>two &amp; more</p>\n".to_owned()
            },
        ]
    );
    let html = &rendered.html;
    assert!(!html.contains("<button"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    let first = html.find(&format!(
        "<div class=\"rho-island\" {ISLAND_ATTRIBUTE}=\"0\"></div>"
    ));
    let second = html.find(&format!(
        "<div class=\"rho-island\" {ISLAND_ATTRIBUTE}=\"1\"></div>"
    ));
    let middle = html.find("<p>Middle</p>");
    assert!(
        first < middle && middle < second && first.is_some(),
        "{html}"
    );
}

#[test]
fn other_fences_stay_escaped_code() {
    let rendered = render_message(
        "```typst\n#let x = <y>\n```\n\n```htmlx\n<b>no</b>\n```\n\n    <i>indented</i>\n",
    );
    let html = &rendered.html;
    assert!(rendered.islands.is_empty(), "{:?}", rendered.islands);
    assert!(
        html.contains("<pre><code class=\"language-typst\">#let x = &lt;y&gt;\n</code></pre>"),
        "{html}"
    );
    assert!(html.contains("&lt;b&gt;no&lt;/b&gt;"), "{html}");
    assert!(html.contains("&lt;i&gt;indented&lt;/i&gt;"), "{html}");
}

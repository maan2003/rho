//! A mock's source: JSX, lowered to the script its island runs.
//!
//! A mock is a module body written in JSX. [`compile`] parses it
//! (`oxc_parser`) only to learn where its JSX, imports and exports are,
//! then writes the script out of the source text itself: every element
//! and fragment becomes a `preact.h(…)` call in its place (the classic
//! JSX transform), and everything else is copied as it was written, line
//! for line, so an error the engine reports names the line the agent
//! wrote.
//!
//! - `h`, `Fragment`, `render`, `Component`, `createContext`, `createRef`,
//!   every Preact hook and `rho` are in scope already ([`super::PRELUDE`]); an
//!   import from `preact` or `preact/hooks` names them again, and any other
//!   import is refused.
//! - `export default` a component, or an element, and the island renders it
//!   into its `<body>`. Without one, the script renders what it likes itself
//!   (`render(<App />, document.body)`).

use std::fmt::Write as _;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    ExportDefaultDeclarationKind, Expression, ImportDeclaration, ImportDeclarationSpecifier,
    JSXAttributeItem, JSXAttributeName, JSXAttributeValue, JSXChild, JSXElement, JSXElementName,
    JSXExpression, JSXFragment, ModuleExportName, Statement,
};
use oxc_ast_visit::Visit;
use oxc_span::{GetSpan as _, SourceType, Span};

/// What a mock's default export is bound to, when it has no name of its
/// own.
const DEFAULT: &str = "__mock";

/// Why a mock's source is no script: where, and what the parser said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsxError {
    /// 1-based, as an editor counts.
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for JsxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// The classic script a mock's JSX `source` runs as, line for line.
pub fn compile(source: &str) -> Result<String, JsxError> {
    let allocator = Allocator::default();
    let parsed = oxc_parser::Parser::new(&allocator, source, SourceType::jsx()).parse();
    if let Some(error) = parsed.diagnostics.errors().next() {
        let offset = error
            .labels
            .first()
            .map_or(0, |label| label.offset() as usize);
        return Err(JsxError {
            line: line_of(source, offset),
            message: error.message.to_string(),
        });
    }
    let refuse = |span: Span, message: &str| JsxError {
        line: line_of(source, span.start as usize),
        message: message.to_owned(),
    };
    let mut edits: Vec<(Span, String)> = Vec::new();
    let mut shown: Option<String> = None;
    for statement in &parsed.program.body {
        match statement {
            Statement::ImportDeclaration(import) => {
                edits.push((
                    import.span,
                    imported(source, import).map_err(|m| refuse(import.span, m))?,
                ));
            }
            Statement::ExportDeclaration(export) => {
                let start = export.declaration.span().start;
                edits.push((Span::new(export.span.start, start), String::new()));
            }
            Statement::ExportNamedDeclaration(export) => {
                edits.push((export.span, String::new()));
            }
            Statement::ExportDefaultDeclaration(export) => {
                let declaration = &export.declaration;
                let prefix = Span::new(export.span.start, declaration.span().start);
                let named = match declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(function) => {
                        function.id.as_ref().map(|id| id.name.to_string())
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                        class.id.as_ref().map(|id| id.name.to_string())
                    }
                    _ => None,
                };
                match named {
                    Some(name) => {
                        edits.push((prefix, String::new()));
                        shown = Some(name);
                    }
                    None => {
                        edits.push((prefix, format!("const {DEFAULT} = ")));
                        let end = declaration.span().end;
                        edits.push((Span::new(end, end), ";".to_owned()));
                        shown = Some(DEFAULT.to_owned());
                    }
                }
            }
            Statement::ExportFromDeclaration(export) => {
                return Err(refuse(export.span, "a mock exports nothing from elsewhere"));
            }
            Statement::ExportAllDeclaration(export) => {
                return Err(refuse(export.span, "a mock exports nothing from elsewhere"));
            }
            _ => {}
        }
    }
    let mut roots = Roots::new(source);
    roots.visit_program(&parsed.program);
    edits.extend(roots.edits);
    edits.sort_by_key(|(span, _)| (span.start, span.end));
    let mut script = splice(source, Span::new(0, source.len() as u32), &edits);
    if let Some(shown) = shown {
        // On the last line, so every line before it is the agent's.
        write!(
            script,
            "\n;preact.render(typeof {shown} === \"function\" ? preact.h({shown}, null) : {shown}, document.body);"
        )
        .expect("writing into a String cannot fail");
    }
    Ok(script)
}

/// What an import says, as the names it binds: Preact and its hooks are
/// in scope already, so an import of them binds a name to one of them.
fn imported(source: &str, import: &ImportDeclaration<'_>) -> Result<String, &'static str> {
    let from = match import.source.value.as_str() {
        Some("preact") => "globalThis.preact",
        Some("preact/hooks") => "globalThis.preactHooks",
        _ => return Err("a mock imports nothing: preact, its hooks and rho are in scope"),
    };
    let mut names = Vec::new();
    for specifier in import.specifiers.iter().flatten() {
        names.push(match specifier {
            ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                let imported = match &specifier.imported {
                    ModuleExportName::IdentifierName(name) => format!(".{}", name.name),
                    ModuleExportName::IdentifierReference(name) => format!(".{}", name.name),
                    // A string literal as written is one in the script too.
                    ModuleExportName::StringLiteral(name) => {
                        format!("[{}]", text(source, name.span))
                    }
                };
                format!("{} = {from}{imported}", specifier.local.name)
            }
            ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                format!("{} = {from}", specifier.local.name)
            }
            ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                format!("{} = {from}", specifier.local.name)
            }
        });
    }
    Ok(if names.is_empty() {
        String::new()
    } else {
        format!("const {};", names.join(", "))
    })
}

/// The outermost elements and fragments one node holds, each with the
/// call it becomes.
struct Roots<'s> {
    source: &'s str,
    edits: Vec<(Span, String)>,
}

impl<'s> Roots<'s> {
    fn new(source: &'s str) -> Self {
        Self {
            source,
            edits: Vec::new(),
        }
    }
}

impl<'a> Visit<'a> for Roots<'_> {
    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        let mut out = Out::new(self.source, it.span.start);
        element(&mut out, it);
        self.edits.push((it.span, out.end(it.span.end)));
    }

    fn visit_jsx_fragment(&mut self, it: &JSXFragment<'a>) {
        let mut out = Out::new(self.source, it.span.start);
        fragment(&mut out, it);
        self.edits.push((it.span, out.end(it.span.end)));
    }
}

/// `span` of `source` with `edits` (sorted, apart) made in it.
fn splice(source: &str, span: Span, edits: &[(Span, String)]) -> String {
    let mut out = String::new();
    let mut at = span.start as usize;
    for (edit, with) in edits {
        out.push_str(&source[at..edit.start as usize]);
        out.push_str(with);
        // What it replaces keeps its lines.
        let replaced = &source[edit.start as usize..edit.end as usize];
        let missing = newlines(replaced).saturating_sub(newlines(with));
        out.extend(std::iter::repeat_n('\n', missing));
        at = edit.end as usize;
    }
    out.push_str(&source[at..span.end as usize]);
    out
}

/// An expression's text, its own JSX lowered.
fn expression(source: &str, expression: &Expression<'_>) -> String {
    let mut roots = Roots::new(source);
    roots.visit_expression(expression);
    splice(source, expression.span(), &roots.edits)
}

/// A call being written in place of some JSX, which keeps each part on
/// the line it was written on.
struct Out<'s> {
    source: &'s str,
    text: String,
    /// How far into the source the text has accounted for its lines.
    at: u32,
}

impl<'s> Out<'s> {
    fn new(source: &'s str, at: u32) -> Self {
        Self {
            source,
            text: String::new(),
            at,
        }
    }

    /// Moves on to the part at `to`, with the lines between.
    fn to(&mut self, to: u32) {
        if to > self.at {
            let skipped = &self.source[self.at as usize..to as usize];
            self.text
                .extend(std::iter::repeat_n('\n', newlines(skipped)));
            self.at = to;
        }
    }

    /// Writes a part made from `span`, which it stands for to its end.
    fn part(&mut self, span: Span, text: &str) {
        self.to(span.start);
        self.text.push_str(text);
        let made = newlines(text);
        let written = newlines(&self.source[span.start as usize..span.end as usize]);
        self.text
            .extend(std::iter::repeat_n('\n', written.saturating_sub(made)));
        self.at = span.end;
    }

    fn push(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn end(mut self, end: u32) -> String {
        self.to(end);
        self.text
    }
}

fn element(out: &mut Out<'_>, it: &JSXElement<'_>) {
    let source = out.source;
    let opening = &it.opening_element;
    out.push("preact.h(");
    let tag = match &opening.name {
        JSXElementName::Identifier(name) => quoted(&name.name),
        JSXElementName::NamespacedName(name) => {
            quoted(&format!("{}:{}", name.namespace.name, name.name.name))
        }
        JSXElementName::IdentifierReference(name) => name.name.to_string(),
        JSXElementName::MemberExpression(name) => text(source, name.span).to_owned(),
        JSXElementName::ThisExpression(_) => "this".to_owned(),
    };
    out.part(opening.name.span(), &tag);
    if opening.attributes.is_empty() {
        out.push(", null");
    } else {
        out.push(", {");
        for (index, attribute) in opening.attributes.iter().enumerate() {
            if index > 0 {
                out.push(", ");
            }
            match attribute {
                JSXAttributeItem::Attribute(attribute) => {
                    let key = match &attribute.name {
                        JSXAttributeName::Identifier(name) => key(&name.name),
                        JSXAttributeName::NamespacedName(name) => {
                            quoted(&format!("{}:{}", name.namespace.name, name.name.name))
                        }
                    };
                    let value = match &attribute.value {
                        None => "true".to_owned(),
                        Some(JSXAttributeValue::StringLiteral(value)) => {
                            // Between its quotes, as written: JSX takes
                            // entities there and no backslash escapes.
                            let inner = Span::new(value.span.start + 1, value.span.end - 1);
                            quoted(&decode_entities(text(source, inner)))
                        }
                        Some(JSXAttributeValue::ExpressionContainer(container)) => {
                            match container.expression.as_expression() {
                                Some(value) => expression(source, value),
                                None => "true".to_owned(),
                            }
                        }
                        Some(JSXAttributeValue::Element(value)) => nested_element(source, value),
                        Some(JSXAttributeValue::Fragment(value)) => nested_fragment(source, value),
                    };
                    out.part(attribute.span, &format!("{key}: {value}"));
                }
                JSXAttributeItem::SpreadAttribute(spread) => {
                    let value = expression(source, &spread.argument);
                    out.part(spread.span, &format!("...{value}"));
                }
            }
        }
        out.push("}");
    }
    children(out, &it.children);
    out.push(")");
}

fn fragment(out: &mut Out<'_>, it: &JSXFragment<'_>) {
    out.push("preact.h(preact.Fragment, null");
    children(out, &it.children);
    out.push(")");
}

fn nested_element(source: &str, it: &JSXElement<'_>) -> String {
    let mut out = Out::new(source, it.span.start);
    element(&mut out, it);
    out.end(it.span.end)
}

fn nested_fragment(source: &str, it: &JSXFragment<'_>) -> String {
    let mut out = Out::new(source, it.span.start);
    fragment(&mut out, it);
    out.end(it.span.end)
}

fn children(out: &mut Out<'_>, children: &[JSXChild<'_>]) {
    let source = out.source;
    for child in children {
        let (span, made) = match child {
            JSXChild::Text(text) => {
                let words = clean_text(self::text(source, text.span));
                (text.span, (!words.is_empty()).then(|| quoted(&words)))
            }
            JSXChild::Element(element) => (element.span, Some(nested_element(source, element))),
            JSXChild::Fragment(fragment) => {
                (fragment.span, Some(nested_fragment(source, fragment)))
            }
            JSXChild::ExpressionContainer(container) => (
                container.span,
                match &container.expression {
                    JSXExpression::EmptyExpression(_) => None,
                    value => value.as_expression().map(|value| expression(source, value)),
                },
            ),
            JSXChild::Spread(spread) => (
                spread.span,
                Some(format!("...{}", expression(source, &spread.expression))),
            ),
        };
        match made {
            Some(made) => {
                out.push(", ");
                out.part(span, &made);
            }
            None => out.part(span, ""),
        }
    }
}

/// A JSX text child as the words it says: lines trimmed where they meet
/// other lines, blank lines gone, the rest joined by a space, entities
/// read (Babel's rule).
fn clean_text(raw: &str) -> String {
    let lines: Vec<&str> = raw.split('\n').collect();
    let last_with_words = lines
        .iter()
        .rposition(|line| line.chars().any(|c| !matches!(c, ' ' | '\t' | '\r')));
    let mut words = String::new();
    for (index, line) in lines.iter().enumerate() {
        let line = line.replace(['\t', '\r'], " ");
        let mut line = line.as_str();
        if index > 0 {
            line = line.trim_start_matches(' ');
        }
        if index + 1 < lines.len() {
            line = line.trim_end_matches(' ');
        }
        if !line.is_empty() {
            words.push_str(line);
            if Some(index) != last_with_words {
                words.push(' ');
            }
        }
    }
    decode_entities(&words)
}

/// `&amp;`, `&#38;` and `&#x26;` as the characters they name; an entity
/// not known stays as written.
fn decode_entities(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let named = match name.strip_prefix('#') {
            Some(number) => match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => number.parse().ok(),
            }
            .and_then(char::from_u32),
            None => ENTITIES
                .iter()
                .find(|(entity, _)| *entity == name)
                .map(|(_, c)| *c),
        };
        match named {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The named entities a mock is likely to write.
const ENTITIES: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{a0}'),
    ("copy", '©'),
    ("reg", '®'),
    ("trade", '™'),
    ("hellip", '…'),
    ("mdash", '—'),
    ("ndash", '–'),
    ("middot", '·'),
    ("bull", '•'),
    ("times", '×'),
    ("divide", '÷'),
    ("plusmn", '±'),
    ("deg", '°'),
    ("laquo", '«'),
    ("raquo", '»'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("larr", '←'),
    ("rarr", '→'),
    ("uarr", '↑'),
    ("darr", '↓'),
    ("harr", '↔'),
    ("check", '✓'),
    ("le", '≤'),
    ("ge", '≥'),
    ("ne", '≠'),
    ("minus", '−'),
    ("euro", '€'),
    ("pound", '£'),
];

/// A prop's key: as written when it is a name, quoted when it is not
/// (`aria-label`).
fn key(name: &str) -> String {
    let mut chars = name.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if plain { name.to_owned() } else { quoted(name) }
}

/// `text` as a JavaScript string literal.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if c.is_control() => {
                write!(out, "\\u{:04x}", c as u32).expect("writing into a String cannot fail")
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn text(source: &str, span: Span) -> &str {
    &source[span.start as usize..span.end as usize]
}

fn newlines(text: &str) -> usize {
    text.bytes().filter(|&b| b == b'\n').count()
}

fn line_of(source: &str, offset: usize) -> usize {
    newlines(&source[..offset.min(source.len())]) + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The script without the line that renders the default export.
    fn lowered(source: &str) -> String {
        compile(source).unwrap()
    }

    #[test]
    fn an_element_is_a_call_with_its_props_and_children() {
        assert_eq!(
            lowered(r#"x = <div class="a" id={id} hidden data-x='1' {...more}>hi {name}!</div>;"#),
            r#"x = preact.h("div", {class: "a", id: id, hidden: true, "data-x": "1", ...more}, "hi ", name, "!");"#
        );
    }

    #[test]
    fn a_capitalised_or_dotted_tag_is_a_component_and_a_fragment_is_preact_s() {
        assert_eq!(
            lowered("x = <><Pick n={1} /><ui.Row/><my-el/></>;"),
            r#"x = preact.h(preact.Fragment, null, preact.h(Pick, {n: 1}), preact.h(ui.Row, null), preact.h("my-el", null));"#
        );
    }

    /// JSX inside an expression inside JSX is lowered too, at any depth;
    /// a comment child and an empty one are nothing.
    #[test]
    fn jsx_in_an_expression_in_jsx_is_lowered() {
        assert_eq!(
            lowered(
                "x = <ul>{/* rows */}{items.map(i => <li key={i} title={<b>t</b>}>{i}</li>)}{}</ul>;"
            ),
            r#"x = preact.h("ul", null, items.map(i => preact.h("li", {key: i, title: preact.h("b", null, "t")}, i)));"#
        );
    }

    /// Babel's whitespace rule: lines trimmed where they meet, blank
    /// lines gone, a space where a line break joined words; entities
    /// read, in text and in attribute strings, which take no backslash
    /// escape.
    #[test]
    fn text_reads_as_jsx_reads_it() {
        let source = "x = <p title=\"a &amp; b\\n\">\n  one\n\n    two &lt;3&#33; &#x2192;&nbsp;\n  <i>x</i>   tail  \n</p>;";
        let script = lowered(source);
        assert_eq!(newlines(&script), newlines(source));
        assert_eq!(
            script.replace('\n', ""),
            "x = preact.h(\"p\", {title: \"a & b\\\\n\"}, \"one two <3! \u{2192}\u{a0}\", preact.h(\"i\", null, \"x\"), \"   tail\");"
        );
    }

    /// `<` that starts no element, and JSX-looking text in strings,
    /// templates, regular expressions and comments, are left alone.
    #[test]
    fn what_is_not_jsx_is_copied_as_written() {
        let source = "const a = b < c && d > e;\nconst s = \"<div>\" + `<b>${f}</b>` + /<i>/.source; // <p>\n/* <q> */";
        assert_eq!(lowered(source), source);
    }

    /// Every line of the agent's keeps its number, so the engine's errors
    /// name the line written.
    #[test]
    fn lines_stay_where_they_were_written() {
        let source = "const a = (\n  <div\n    id=\"x\"\n  >\n    {/* c\n    d */}\n    <b>{1 +\n 2}</b>\n  </div>\n);\nthrow new Error(\"line 11\");";
        let script = lowered(source);
        assert_eq!(newlines(&script), newlines(source), "{script}");
        assert_eq!(
            script.lines().nth(10),
            Some("throw new Error(\"line 11\");")
        );
        assert!(
            script.contains("{1 +\n 2}") || script.contains("1 +\n 2"),
            "{script}"
        );
    }

    /// `export default` names what the island renders: a component by
    /// its name, anything else bound first.
    #[test]
    fn the_default_export_is_rendered_into_the_body() {
        let mount = |shown: &str| {
            format!(
                "\n;preact.render(typeof {shown} === \"function\" ? preact.h({shown}, null) : {shown}, document.body);"
            )
        };
        assert_eq!(
            lowered("export default function App() { return <p/>; }\nApp.x = 1;"),
            format!(
                "function App() {{ return preact.h(\"p\", null); }}\nApp.x = 1;{}",
                mount("App")
            )
        );
        assert_eq!(
            lowered("export default () => <p/>"),
            format!(
                "const __mock = () => preact.h(\"p\", null);{}",
                mount("__mock")
            )
        );
        assert_eq!(
            lowered("export default <p/>;"),
            format!("const __mock = preact.h(\"p\", null);;{}", mount("__mock"))
        );
        assert_eq!(
            lowered("export const n = 1;\nexport { n as m };\nrender(<p/>, document.body);"),
            "const n = 1;\n\nrender(preact.h(\"p\", null), document.body);"
        );
    }

    /// Preact and its hooks are in scope; importing them names them
    /// again. Nothing else imports.
    #[test]
    fn preact_imports_name_what_is_in_scope_and_nothing_else_imports() {
        assert_eq!(
            lowered(
                "import { useState, useEffect as after } from \"preact/hooks\";\nimport { render } from 'preact';\nimport * as P from \"preact\";"
            ),
            "const useState = globalThis.preactHooks.useState, after = globalThis.preactHooks.useEffect;\nconst render = globalThis.preact.render;\nconst P = globalThis.preact;"
        );
        assert_eq!(
            compile("const a = 1;\nimport x from \"./x.js\";"),
            Err(JsxError {
                line: 2,
                message: "a mock imports nothing: preact, its hooks and rho are in scope".into(),
            })
        );
    }

    /// A syntax error is the parser's message and the line it is on,
    /// never a panic.
    #[test]
    fn a_syntax_error_says_its_line() {
        for (source, line) in [
            ("const a = 1;\nconst b = <div>;\n", 2),
            ("const x = <a></b>;", 1),
            ("\n\nfunction (", 3),
        ] {
            let error = compile(source).unwrap_err();
            assert_eq!(error.line, line, "{source:?}: {error}");
            assert!(!error.message.is_empty());
        }
    }
}

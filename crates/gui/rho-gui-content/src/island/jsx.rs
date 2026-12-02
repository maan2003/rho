//! A mock's source: JSX or TSX, compiled to the script its island runs.
//!
//! A mock is a module body written in TSX (and so in JSX, which TSX
//! holds). [`compile`] parses it (`oxc_parser`), turns its imports and
//! exports into what an island's one script can run, then lowers its JSX
//! to `preact.h(…)` calls (the classic transform) and strips its types
//! with `oxc_transformer`, and prints the script with `oxc_codegen`.
//!
//! - `h`, `Fragment`, `render`, `Component`, `createContext`, `createRef`,
//!   every Preact hook and `rho` are in scope already ([`super::PRELUDE`]); an
//!   import from `preact` or `preact/hooks` names them again, an import of
//!   types alone is erased, and any other import is refused.
//! - `export default` a component, or an element, and the island renders it
//!   into its `<body>`. Without one, the script renders what it likes itself
//!   (`render(<App />, document.body)`).

use std::borrow::Cow;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    ExportDefaultDeclarationKind, ImportDeclaration, ImportDeclarationSpecifier, ModuleExportName,
    Statement,
};
use oxc_codegen::{Codegen, CodegenOptions};
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan as _, SourceType, Span};
use oxc_transformer::{JsxOptions, JsxRuntime, TransformOptions, Transformer, TypeScriptOptions};

/// What a mock's default export is bound to, when it has no name of its
/// own.
const DEFAULT: &str = "__mock";

const PRAGMA: &str = "preact.h";
const PRAGMA_FRAG: &str = "preact.Fragment";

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

/// The classic script a mock's TSX `source` runs as.
pub fn compile(source: &str) -> Result<String, JsxError> {
    let script = unmoduled(source)?;
    let allocator = Allocator::default();
    let parsed = oxc_parser::Parser::new(&allocator, &script, SourceType::tsx()).parse();
    // `unmoduled` parsed it already; what it wrote parses too, but its
    // errors are named in the lines it kept.
    first_error(&script, parsed.diagnostics.errors())?;
    let mut program = parsed.program;
    // As the transformer needs it: room for the bindings it adds, and the
    // values of enum members, which it inlines.
    let semantic = SemanticBuilder::new()
        .with_excess_capacity(2.0)
        .with_enum_eval(true)
        .build(&program);
    first_error(&script, semantic.diagnostics.iter())?;
    let options = TransformOptions {
        typescript: TypeScriptOptions {
            jsx_pragma: Cow::Borrowed(PRAGMA),
            jsx_pragma_frag: Cow::Borrowed(PRAGMA_FRAG),
            ..TypeScriptOptions::default()
        },
        jsx: JsxOptions {
            runtime: JsxRuntime::Classic,
            pragma: Some(PRAGMA.to_owned()),
            pragma_frag: Some(PRAGMA_FRAG.to_owned()),
            // Nothing minifies a mock: the marks would be noise.
            pure: false,
            ..JsxOptions::enable()
        },
        ..TransformOptions::default()
    };
    let transformed = Transformer::new(&allocator, Path::new("mock.tsx"), &options)
        .build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    first_error(&script, transformed.diagnostics.iter())?;
    // The `;`s that keep each edit apart from the lines around it.
    program
        .body
        .retain(|statement| !matches!(statement, Statement::EmptyStatement(_)));
    Ok(Codegen::new()
        .with_options(CodegenOptions::default())
        .build(&program)
        .code)
}

/// The first of `errors`, as a [`JsxError`] on its line of `source`.
fn first_error<'e>(
    source: &str,
    mut errors: impl Iterator<Item = &'e oxc_diagnostics::OxcDiagnostic>,
) -> Result<(), JsxError> {
    let Some(error) = errors.next() else {
        return Ok(());
    };
    let offset = error
        .labels
        .first()
        .map_or(0, |label| label.offset() as usize);
    Err(JsxError {
        line: line_of(source, offset),
        message: error.message.to_string(),
    })
}

/// `source` with its imports and exports made into what one script runs,
/// line for line, so an error in what is left names a line written: an
/// import of Preact binds its names, an export is its declaration, and the
/// default export is rendered on a last line of its own.
fn unmoduled(source: &str) -> Result<String, JsxError> {
    let allocator = Allocator::default();
    let parsed = oxc_parser::Parser::new(&allocator, source, SourceType::tsx()).parse();
    first_error(source, parsed.diagnostics.errors())?;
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
            Statement::ExportFromDeclaration(export) => {
                return Err(refuse(export.span, "a mock exports nothing from elsewhere"));
            }
            Statement::ExportDefaultDeclaration(export) => {
                let declaration = &export.declaration;
                let prefix = Span::new(export.span.start, declaration.span().start);
                let named = match declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(function) => {
                        Some(function.id.as_ref().map(|id| id.name.to_string()))
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                        Some(class.id.as_ref().map(|id| id.name.to_string()))
                    }
                    // A type is no page: it is erased, and nothing shows.
                    ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => {
                        edits.push((prefix, String::new()));
                        continue;
                    }
                    _ => None,
                };
                match named.flatten() {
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
            Statement::ExportAllDeclaration(export) => {
                return Err(refuse(export.span, "a mock exports nothing from elsewhere"));
            }
            Statement::TSExportAssignment(export) => {
                return Err(refuse(export.span, "a mock exports with `export default`"));
            }
            Statement::TSNamespaceExportDeclaration(export) => {
                edits.push((export.span, String::new()));
            }
            _ => {}
        }
    }
    edits.sort_by_key(|(span, _)| (span.start, span.end));
    let mut script = splice(source, &edits);
    if let Some(shown) = shown {
        // On the last line, so every line before it is the agent's.
        script.push_str(&format!(
            "\n;preact.render(typeof {shown} === \"function\" ? preact.h({shown}, null) : {shown}, document.body);"
        ));
    }
    Ok(script)
}

/// What an import says, as the names it binds: Preact and its hooks are
/// in scope already, so an import of them binds a name to one of them. An
/// import of types alone binds nothing a script sees.
fn imported(source: &str, import: &ImportDeclaration<'_>) -> Result<String, &'static str> {
    if import.import_kind.is_type() {
        return Ok(String::new());
    }
    let from = match import.source.value.as_str() {
        Some("preact") => "globalThis.preact",
        Some("preact/hooks") => "globalThis.preactHooks",
        _ => return Err("a mock imports nothing: preact, its hooks and rho are in scope"),
    };
    let mut names = Vec::new();
    for specifier in import.specifiers.iter().flatten() {
        names.push(match specifier {
            ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                if specifier.import_kind.is_type() {
                    continue;
                }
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

/// `source` with `edits` (sorted, apart) made in it, each keeping the
/// lines of what it replaces.
fn splice(source: &str, edits: &[(Span, String)]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (edit, with) in edits {
        out.push_str(&source[at..edit.start as usize]);
        out.push_str(with);
        let replaced = &source[edit.start as usize..edit.end as usize];
        let missing = newlines(replaced).saturating_sub(newlines(with));
        out.extend(std::iter::repeat_n('\n', missing));
        at = edit.end as usize;
    }
    out.push_str(&source[at..]);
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

    /// The script with each run of white space one space, as the printer
    /// lays it out in lines and tabs of its own.
    fn lowered(source: &str) -> String {
        let script = compile(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
        script.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    const MOUNT: &str =
        "preact.render(typeof {} === \"function\" ? preact.h({}, null) : {}, document.body);";

    fn mounting(shown: &str) -> String {
        MOUNT.replace("{}", shown)
    }

    #[test]
    fn an_element_is_a_call_with_its_props_and_children() {
        assert_eq!(
            lowered(r#"x = <div class="a" id={id} hidden data-x='1' {...more}>hi {name}!</div>;"#),
            r#"x = preact.h("div", { class: "a", id, hidden: true, "data-x": "1", ...more }, "hi ", name, "!");"#
        );
    }

    #[test]
    fn a_capitalised_or_dotted_tag_is_a_component_and_a_fragment_is_preact_s() {
        assert_eq!(
            lowered("x = <><Pick n={1} /><ui.Row/><my-el/></>;"),
            r#"x = preact.h(preact.Fragment, null, preact.h(Pick, { n: 1 }), preact.h(ui.Row, null), preact.h("my-el", null));"#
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
            r#"x = preact.h("ul", null, items.map((i) => preact.h("li", { key: i, title: preact.h("b", null, "t") }, i)));"#
        );
    }

    /// Babel's whitespace rule: lines trimmed where they meet, blank
    /// lines gone, a space where a line break joined words; entities
    /// read, in text and in attribute strings.
    #[test]
    fn text_reads_as_jsx_reads_it() {
        let script = compile(
            "x = <p title=\"a &amp; b\">\n  one\n\n    two &lt;3&#33; &#x2192;&nbsp;\n  <i>x</i>   tail  \n</p>;",
        )
        .unwrap();
        // The printer may write a character or its escape.
        let script = script
            .replace("\\u2192", "\u{2192}")
            .replace("\\xA0", "\u{a0}");
        assert!(script.contains(r#"title: "a & b""#), "{script}");
        assert!(
            script.contains("\"one two <3! \u{2192}\u{a0}\""),
            "{script}"
        );
        assert!(script.contains(r#""   tail""#), "{script}");
    }

    /// `<` that starts no element, and JSX-looking text in strings,
    /// templates and regular expressions, are left alone.
    #[test]
    fn what_is_not_jsx_is_left_alone() {
        assert_eq!(
            lowered(
                "const a = b < c && d > e;\nconst s = \"<div>\" + `<b>${f}</b>` + /<i>/.source;"
            ),
            "const a = b < c && d > e; const s = \"<div>\" + `<b>${f}</b>` + /<i>/.source;"
        );
    }

    /// `export default` names what the island renders: a component by
    /// its name, anything else bound first; other exports are their
    /// declarations.
    #[test]
    fn the_default_export_is_rendered_into_the_body() {
        assert_eq!(
            lowered("export default function App() { return <p/>; }\nApp.x = 1;"),
            format!(
                "function App() {{ return preact.h(\"p\", null); }} App.x = 1; {}",
                mounting("App")
            )
        );
        assert_eq!(
            lowered("export default () => <p/>"),
            format!(
                "const __mock = () => preact.h(\"p\", null); {}",
                mounting("__mock")
            )
        );
        assert_eq!(
            lowered("export default <p/>;"),
            format!(
                "const __mock = preact.h(\"p\", null); {}",
                mounting("__mock")
            )
        );
        assert_eq!(
            lowered("export const n = 1;\nexport { n as m };\nrender(<p/>, document.body);"),
            "const n = 1; render(preact.h(\"p\", null), document.body);"
        );
        for source in ["export { a } from \"./a\";", "export * from \"./a\";"] {
            assert_eq!(
                compile(&format!("const x = 1;\n{source}")),
                Err(JsxError {
                    line: 2,
                    message: "a mock exports nothing from elsewhere".into(),
                })
            );
        }
    }

    /// Preact and its hooks are in scope; importing them names them
    /// again, and importing types only binds nothing. Nothing else
    /// imports.
    #[test]
    fn preact_imports_name_what_is_in_scope_and_nothing_else_imports() {
        assert_eq!(
            lowered(
                "import { useState, useEffect as after } from \"preact/hooks\";\nimport { render, type VNode } from 'preact';\nimport * as P from \"preact\";\nimport type { Row } from \"./rows\";\nlet v: VNode | Row;"
            ),
            "const useState = globalThis.preactHooks.useState, after = globalThis.preactHooks.useEffect; const render = globalThis.preact.render; const P = globalThis.preact; let v;"
        );
        assert_eq!(
            compile("const a = 1;\nimport x from \"./x.js\";"),
            Err(JsxError {
                line: 2,
                message: "a mock imports nothing: preact, its hooks and rho are in scope".into(),
            })
        );
    }

    /// TSX: its types go, and what they annotate stays; a generic call,
    /// typed props, an interface and its export, `as const`, `satisfies`,
    /// a generic arrow and an enum.
    #[test]
    fn tsx_compiles_to_the_script_without_its_types() {
        assert_eq!(
            lowered(
                "export interface Props { name: string; n?: number }\n\
                 type Pick = \"A\" | \"B\";\n\
                 const layouts = [\"A\", \"B\"] as const;\n\
                 const first = <T,>(xs: readonly T[]): T => xs[0];\n\
                 enum Tone { Quiet, Loud }\n\
                 export default function App({ name, n = 1 }: Props) {\n\
                 const [note, setNote] = useState<string>(\"\");\n\
                 const pick = { layout: first(layouts) as Pick } satisfies object;\n\
                 return <b data-tone={Tone.Loud}>{name}{note}{n}</b>;\n\
                 }"
            ),
            format!(
                "const layouts = [\"A\", \"B\"]; const first = (xs) => xs[0]; \
                 var Tone = /* @__PURE__ */ function(Tone) {{ Tone[Tone[\"Quiet\"] = 0] = \"Quiet\"; \
                 Tone[Tone[\"Loud\"] = 1] = \"Loud\"; return Tone; }}(Tone || {{}}); \
                 function App({{ name, n = 1 }}) {{ const [note, setNote] = useState(\"\"); \
                 const pick = {{ layout: first(layouts) }}; \
                 return preact.h(\"b\", {{ \"data-tone\": Tone.Loud }}, name, note, n); }} {}",
                mounting("App")
            )
        );
    }

    /// A syntax error, or one the transform finds, is its message and the
    /// line it is on, never a panic.
    #[test]
    fn an_error_says_its_line() {
        for (source, line) in [
            ("const a = 1;\nconst b = <div>;\n", 2),
            ("const x = <a></b>;", 1),
            ("\n\nfunction (", 3),
            ("const a: number = 1;\nconst b = (c: = 2;", 2),
            // A namespaced tag parses, and the transform refuses it.
            (
                "import { h } from \"preact\";\n\nconst x = <svg:rect />;",
                3,
            ),
        ] {
            let error = compile(source).unwrap_err();
            assert_eq!(error.line, line, "{source:?}: {error}");
            assert!(!error.message.is_empty());
        }
    }
}

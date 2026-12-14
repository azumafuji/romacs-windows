//! Read a defsubr! signature. The Rust macro checks the function body.
use super::{Path, Token, primitive_error, source_gate};
use std::collections::BTreeSet;

pub(super) struct Header<'a> {
    pub(super) tokens: &'a [Token<'a>],
    pub(super) pos: usize,
    pub(super) path: &'a Path,
    pub(super) line: usize,
}
impl Header<'_> {
    pub(super) fn fail(&self, message: &str) -> ! {
        primitive_error(self.path, self.line, message)
    }
    pub(super) fn peek(&self) -> &str {
        self.tokens.get(self.pos).map_or("", |t| t.text)
    }
    /// `expect("fn")` past an attribute, `#[...]`, when one comes first: a
    /// primitive's body may declare an expected lint (defsubr!'s attribute arm).
    fn function(&mut self) {
        if self.peek() == "#" && self.tokens.get(self.pos + 1).is_some_and(|t| t.text == "[") {
            self.pos += 1;
            self.group();
        }
        self.expect("fn");
    }
    pub(super) fn expect(&mut self, text: &str) {
        if self.peek() != text {
            self.fail(&format!(
                "malformed declaration: expected {text:?}, found {:?}",
                self.peek()
            ));
        }
        self.pos += 1;
    }
    pub(super) fn ident(&mut self) -> String {
        let text = self.peek();
        if !identifier(text) {
            self.fail("malformed declaration: expected identifier");
        }
        let value = text.to_owned();
        self.pos += 1;
        value
    }
    pub(super) fn string(&mut self) -> String {
        let value = self
            .tokens
            .get(self.pos)
            .and_then(|t| t.string.clone())
            .unwrap_or_else(|| self.fail("malformed declaration: expected string literal"));
        self.pos += 1;
        if value.is_empty() {
            self.fail("empty declaration string");
        }
        value
    }
    pub(super) fn group(&mut self) {
        let close = match self.peek() {
            "(" => ")",
            "[" => "]",
            "{" => "}",
            _ => self.fail("malformed declaration: expected delimited group"),
        };
        self.pos += 1;
        while self.peek() != close {
            match self.peek() {
                "" | ")" | "]" | "}" => self.fail("malformed declaration: unbalanced delimiters"),
                "(" | "[" | "{" => self.group(),
                _ => self.pos += 1,
            }
        }
        self.pos += 1;
    }
}

pub(super) struct PrimitiveRow {
    pub(super) name: String,
    pub(super) module: String,
    pub(super) ident: String,
    pub(super) gnu: String,
    pub(super) effect: String,
    pub(super) source: String,
    pub(super) line: usize,
    pub(super) gate: Option<&'static str>,
    pub(super) arity: usize,
    pub(super) max: Option<usize>,
    pub(super) doc: Option<String>,
}


pub(super) fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric())
}

pub(super) fn declaration(
    path: &Path, ts: &[Token], pos: usize, module: &str, source: &str,
) -> PrimitiveRow {
    let mut h = Header {
        tokens: ts,
        pos: pos + 2,
        path,
        line: ts[pos].line,
    };
    let close = match h.peek() {
        "{" => "}",
        "(" => ")",
        "[" => "]",
        _ => h.fail("malformed declaration: expected macro delimiter"),
    };
    h.pos += 1;
    h.expect("name");
    h.expect("=");
    let name = h.string();
    h.expect(",");
    h.expect("gnu");
    h.expect("=");
    let gnu = h.string();
    h.expect(",");
    h.expect("effect");
    h.expect("=");
    let effect = h.ident();
    h.expect(",");
    h.function();
    let ident = h.ident();
    let (arity, max) = arguments(&mut h);
    function_body(&mut h);
    h.expect(close);
    PrimitiveRow {
        name,
        module: module.to_owned(),
        ident,
        gnu,
        effect,
        source: source.to_owned(),
        line: h.line,
        gate: source_gate(source),
        arity,
        max,
        doc: None,
    }
}

fn function_body(h: &mut Header<'_>) {
    // A body's return type can change without changing header
    // discovery. Rust still checks the actual macro/body grammar.
    if h.peek() == "-" {
        h.expect("-");
        h.expect(">");
        h.ident();
    }
    if h.peek() != "{" {
        h.fail("malformed declaration: expected function body");
    }
    h.group();
}

/// Required arguments first, then optional ones and at most one rest name.
fn arguments(h: &mut Header<'_>) -> (usize, Option<usize>) {
    h.expect("(");
    let mut names = BTreeSet::from([h.ident()]); // Untyped context argument.
    let mut required = 0;
    let mut optional = false;
    while h.peek() != ")" {
        if h.peek() == ";" {
            h.expect(";");
            match h.ident().as_str() {
                "optional" if !optional => optional = true,
                "rest" => {
                    argument_name(h, &mut names);
                    if h.peek() == "," { h.expect(","); }
                    h.expect(")");
                    return (required, None);
                }
                _ => h.fail("expected optional arguments followed by rest"),
            }
        } else {
            h.expect(",");
            if h.peek() == ")" { break; }
        }
        argument_name(h, &mut names);
        h.expect(":");
        if !matches!(h.ident().as_str(), "Value" | "Integer" | "List") {
            h.fail("unsupported primitive argument type (expected Value, Integer or List)");
        }
        if !optional { required += 1; }
    }
    h.expect(")");
    (required, Some(names.len() - 1))
}

fn argument_name(h: &mut Header<'_>, names: &mut BTreeSet<String>) {
    if !names.insert(h.ident()) {
        h.fail("duplicate argument identifier");
    }
}

//! An XML element read as xml.el's `xml-parse-region` reads it (no DTD, no
//! namespace expansion), for XMPP stanzas: jabber-xml.el's
//! `jabber-xml-parse-next-stanza` reads the first complete element of its
//! connection's buffer with it, and xml.el reads whatever it declines.
//!
//! What xml.el builds, and so what this builds: an element is (NAME ATTRS
//! . CHILDREN), NAME and each attribute name an interned symbol, ATTRS in
//! document order with entity and character references replaced, CHILDREN
//! the sub-elements and every run of text between them, whitespace too,
//! references replaced and then CR LF and lone CR made LF.  A CDATA section
//! is a child string of its own, with the text that follows it up to the
//! next tag.  Declined, so that xml.el reads it (and signals what it
//! signals): comments, processing instructions, DOCTYPE, an entity other
//! than the five predefined ones, a character reference that names no
//! character, a name outside ASCII, attributes not parted by space, and
//! anything not well-formed.
//!
//! The same reader, given a document context, reads a whole document as libxml2 does
//! for `libxml-parse-xml-region` (xml.c: no RECOVER, NOBLANKS, entities
//! left unsubstituted): see [`parse_document`].

use std::collections::{HashMap, HashSet};

use super::Node;

mod dtd;
mod content;
use content::line_ends;

/// What reading the first element of a text found.
#[derive(Debug, PartialEq)]
pub enum Read {
    /// No complete element yet: the text ends inside it, or holds no `<`.
    Incomplete,
    /// Something this reader leaves to xml.el.
    Declined,
    /// The element, and the byte offset just after it.
    Element(Node, usize),
}

/// Why a read stopped short of an element.
enum Stop {
    Incomplete,
    Declined,
}

type Step<T> = Result<T, Stop>;

/// The first element of TEXT, skipping what precedes its `<` as xml.el's
/// buffer loop does.
#[must_use]
pub fn read_first_element(text: &str) -> Read {
    let bytes = text.as_bytes();
    let Some(open) = bytes.iter().position(|&b| b == b'<') else { return Read::Incomplete };
    let mut reader = Reader { text, bytes, at: open, depth: 0, doc: None, top: true };
    match reader.element() {
        Ok(node) => Read::Element(node, reader.at),
        Err(Stop::Incomplete) => Read::Incomplete,
        Err(Stop::Declined) => Read::Declined,
    }
}

struct Reader<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    depth: usize,
    /// What a document read keeps; None reads as xml.el does.
    doc: Option<Doc>,
    /// Whether this is the document itself, not an entity's text.
    top: bool,
}

/// Elements nested deeper than this are xml.el's (which reaches its own
/// limit), so a hostile stanza cannot exhaust the native stack; they end a
/// document read, whose limit is libxml2's own.
const MAX_DEPTH: usize = 256;

fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b':' || b == b'_'
}

fn name_char(b: u8) -> bool {
    name_start(b) || b.is_ascii_digit() || b == b'.' || b == b'-'
}

impl Reader<'_> {
    fn peek(&self) -> Step<u8> {
        self.bytes.get(self.at).copied().ok_or(Stop::Incomplete)
    }

    fn starts(&self, prefix: &str) -> bool {
        self.bytes[self.at..].starts_with(prefix.as_bytes())
    }

    /// Whether the rest of the text could still begin with PREFIX: it is a
    /// prefix of PREFIX, so more input decides.
    fn could_start(&self, prefix: &str) -> bool {
        prefix.as_bytes().starts_with(&self.bytes[self.at..])
    }

    fn skip_space(&mut self) {
        while self.bytes.get(self.at).is_some_and(|&b| space(b)) {
            self.at += 1;
        }
    }

    /// A name at point; outside a document, a name byte beyond ASCII is
    /// declined.
    fn name(&mut self) -> Step<String> {
        let start = self.at;
        if self.doc.is_some() {
            let mut chars = self.text[start..].chars();
            if !chars.next().is_some_and(xml_name_start) {
                return Err(Stop::Declined);
            }
            let rest = chars.as_str();
            let end = rest.find(|c| !xml_name_char(c)).unwrap_or(rest.len());
            self.at = self.text.len() - rest.len() + end;
            return Ok(self.text[start..self.at].to_string());
        }
        match self.peek()? {
            b if name_start(b) => self.at += 1,
            b if b >= 0x80 => return Err(Stop::Declined),
            _ => return Err(Stop::Declined),
        }
        loop {
            match self.bytes.get(self.at) {
                Some(&b) if name_char(b) => self.at += 1,
                Some(&b) if b >= 0x80 => return Err(Stop::Declined),
                Some(_) => return Ok(self.text[start..self.at].to_string()),
                None => return Err(Stop::Incomplete),
            }
        }
    }

    /// The element whose `<` is at point.
    fn element(&mut self) -> Step<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Stop::Declined);
        }
        if let Some(doc) = &mut self.doc {
            doc.enter_element();
        }
        let node = self.element_body();
        if let Some(doc) = &mut self.doc {
            doc.leave_element();
        }
        self.depth -= 1;
        node
    }

    fn element_body(&mut self) -> Step<Node> {
        // `<` then a name: anything else at a tag (`<?', `<!', `</') is
        // xml.el's, or more input.
        self.at += 1;
        let next = self.peek()?;
        if self.doc.is_none() && !name_start(next) {
            return Err(Stop::Declined);
        }
        let name = self.name()?;
        let mut attrs = Vec::new();
        let mut seen = HashSet::new();
        loop {
            self.skip_space();
            match self.peek()? {
                b'/' => {
                    self.at += 1;
                    if self.peek()? != b'>' { return Err(Stop::Declined); }
                    self.at += 1;
                    let (name, attrs) = self.resolve(name, attrs);
                    return Ok(Node::Element { name, attrs, children: Vec::new() });
                }
                b'>' => {
                    self.at += 1;
                    let (resolved, attrs) = self.resolve(name.clone(), attrs);
                    let children = if self.doc.is_some() { self.content(Some((&name, &resolved)))? } else { self.children(&name)? };
                    return Ok(Node::Element { name: resolved, attrs, children });
                }
                _ => attrs.push(self.attribute(&name, &mut seen)?),
            }
        }
    }

    fn attribute(&mut self, element: &str, seen: &mut HashSet<String>) -> Step<(String, String)> {
        let attr = self.name()?;
        self.skip_space();
        if self.peek()? != b'=' { return Err(Stop::Declined); }
        self.at += 1;
        self.skip_space();
        let quote = self.peek()?;
        if quote != b'"' && quote != b'\'' { return Err(Stop::Declined); }
        self.at += 1;
        let start = self.at;
        let len = self.bytes[start..].iter().position(|&b| b == quote).ok_or(Stop::Incomplete)?;
        if !seen.insert(attr.clone()) { return Err(Stop::Declined); }
        let value = if self.doc.is_some() {
            self.attribute_value(element, &attr, start + len)?
        } else {
            expand(&self.text[start..start + len])?
        };
        self.at = start + len + 1;
        // xml.el permits adjacent attributes, jabber-xml.el's stanza scan does not.
        match self.peek()? {
            b if space(b) || matches!(b, b'/' | b'>') => Ok((attr, value)),
            _ => Err(Stop::Declined),
        }
    }

    /// The children of the element NAME, through its end tag.
    fn children(&mut self, name: &str) -> Step<Vec<Node>> {
        let mut children = Vec::new();
        loop {
            if self.peek()? != b'<' {
                let text = self.text_run()?;
                children.push(Node::Text(text));
                continue;
            }
            if self.starts("</") {
                self.end_tag(name)?;
                return Ok(children);
            }
            if self.starts("<![CDATA[") {
                let start = self.at + "<![CDATA[".len();
                let len = self.text[start..].find("]]>").ok_or(Stop::Incomplete)?;
                self.at = start + len + 3;
                let mut text = self.text[start..start + len].to_string();
                if self.peek()? != b'<' {
                    text.push_str(&self.text_run()?);
                }
                children.push(Node::Text(text));
                continue;
            }
            if self.could_start("<![CDATA[") || self.could_start("</") {
                return Err(Stop::Incomplete);
            }
            if self.starts("<!") || self.starts("<?") {
                return Err(Stop::Declined);
            }
            children.push(self.element()?);
        }
    }

    /// The end tag at point, which closes the element NAME.
    fn end_tag(&mut self, name: &str) -> Step<()> {
        self.at += 2;
        let end = self.name()?;
        self.skip_space();
        if self.peek()? != b'>' {
            return Err(Stop::Declined);
        }
        self.at += 1;
        if end == name { Ok(()) } else { Err(Stop::Declined) }
    }

    /// The text from point to the next `<`, references replaced, then line
    /// ends made LF (xml.el's `xml-parse-string`).
    fn text_run(&mut self) -> Step<String> {
        let start = self.at;
        let len = self.bytes[start..].iter().position(|&b| b == b'<').ok_or(Stop::Incomplete)?;
        self.at = start + len;
        let expanded = expand(&self.text[start..start + len])?;
        Ok(if expanded.contains('\r') { expanded.replace("\r\n", "\n").replace('\r', "\n") } else { expanded })
    }
}

/// TEXT with its entity and character references replaced: the five
/// predefined entities and numeric references naming a character.
fn expand(text: &str) -> Step<String> {
    if !text.contains('&') {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let semi = after.find(';').ok_or(Stop::Declined)?;
        let reference = &after[..semi];
        let replacement = if let Some(c) = predefined(reference) {
            c
        } else {
            let (digits, radix) = match reference.strip_prefix('#') {
                Some(hex) if hex.starts_with('x') => (&hex[1..], 16),
                Some(dec) => (dec, 10),
                None => return Err(Stop::Declined),
            };
            let valid = !digits.is_empty()
                && digits.bytes().all(|b| if radix == 16 { b.is_ascii_hexdigit() } else { b.is_ascii_digit() });
            if !valid { return Err(Stop::Declined); }
            let code = u32::from_str_radix(digits, radix).map_err(|_| Stop::Declined)?;
            char::from_u32(code).filter(|&c| c != '\0').ok_or(Stop::Declined)?
        };
        out.push(replacement);
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// libxml2's entities nested deeper than this end the document.
const MAX_ENTITY_DEPTH: usize = 19;
/// Content models nested deeper than this end it too.
const MAX_MODEL_DEPTH: usize = 256;
/// parser.c's `XML_ENT_FIXED_COST`, `XML_PARSER_ALLOWED_EXPANSION` and
/// `XML_MAX_AMPLIFICATION_DEFAULT`.
const ENTITY_FIXED_COST: u64 = 20;
const ALLOWED_EXPANSION: u64 = 1_000_000;
const MAX_AMPLIFICATION: u64 = 5;

/// XML 1.0's Char.
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

/// XML 1.0 fifth edition's `NameStartChar`.
fn xml_name_start(c: char) -> bool {
    matches!(c, ':' | '_' | 'a'..='z' | 'A'..='Z' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
             | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}'
             | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
             | '\u{10000}'..='\u{EFFFF}')
}

/// XML 1.0 fifth edition's `NameChar`.
fn xml_name_char(c: char) -> bool {
    xml_name_start(c) || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

fn predefined(name: &str) -> Option<char> {
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "apos" => '\'',
        "quot" => '"',
        _ => return None,
    })
}

/// NAME's prefix and local part when it has the form PREFIX:LOCAL, with no
/// second colon; libxml2 keeps any other name whole.
fn qname(name: &str) -> Option<(&str, &str)> {
    let (prefix, local) = name.split_once(':')?;
    let start = local.chars().next()?;
    (!prefix.is_empty() && xml_name_start(start) && !local.contains(':')).then_some((prefix, local))
}

/// A general entity of the internal subset.
#[derive(Clone)]
enum Entity {
    /// Its replacement text: character references replaced, others kept.
    Internal(String),
    /// SYSTEM or PUBLIC, never read (NONET, and no NOENT).
    External,
    Unparsed,
}

/// xml:space while an element is read, libxml2's `ctxt->space`.
#[derive(Clone, Copy, PartialEq)]
enum Space {
    /// The default: blank runs are judged.
    Unset,
    /// The element has kept text, so its blank runs are all kept.
    Text,
    Preserve,
    Default,
}

/// What a document read keeps beyond one element.
#[derive(Default)]
struct Doc {
    entities: HashMap<String, Entity>,
    parameters: HashMap<String, Option<String>>,
    /// Whether an element's declared content is mixed (xmlIsMixedElement).
    mixed: HashMap<String, bool>,
    /// ELEMENT\0ATTRIBUTE names declared with a type other than CDATA.
    tokenized: HashSet<String>,
    /// An undefined entity is then no error: the external subset or a
    /// parameter entity may define it.
    external: bool,
    standalone: bool,
    /// Entities proven well-formed, in content and in attributes, and those
    /// being checked or expanded, never more than `MAX_ENTITY_DEPTH`.
    content_ok: HashSet<String>,
    attribute_ok: HashSet<String>,
    checking: Vec<String>,
    /// xmlParserEntityCheck's account: what each checked entity expands to,
    /// what the references so far came to, and the input consumed so far.
    expanded: HashMap<String, u64>,
    cost: u64,
    consumed: u64,
    space: Vec<Space>,
    /// The number of open declarations of each namespace prefix, and the
    /// prefixes each open element declared.
    prefixes: HashMap<String, usize>,
    declared: Vec<Vec<String>>,
}

impl Doc {
    fn enter_element(&mut self) {
        let inherited = match self.space.last() {
            None | Some(Space::Text) => Space::Unset,
            Some(&space) => space,
        };
        self.space.push(inherited);
        self.declared.push(Vec::new());
    }

    fn leave_element(&mut self) {
        self.space.pop();
        for prefix in self.declared.pop().unwrap_or_default() {
            if let Some(count) = self.prefixes.get_mut(&prefix) {
                *count -= 1;
            }
        }
    }

    fn bound(&self, prefix: &str) -> bool {
        prefix == "xml" || self.prefixes.get(prefix).is_some_and(|&count| count > 0)
    }

    /// Charge one reference to text of SIZE bytes to the amplification
    /// account; a document that outgrows it ends, as it does in libxml2.
    fn charge(&mut self, size: u64) -> Step<()> {
        self.cost = self.cost.saturating_add(size + ENTITY_FIXED_COST);
        if self.cost > ALLOWED_EXPANSION && self.cost / MAX_AMPLIFICATION > self.consumed { Err(Stop::Declined) } else { Ok(()) }
    }

    /// An undefined entity is fatal unless something unread may define it.
    fn undefined_is_fatal(&self) -> bool {
        self.standalone || !self.external
    }
}

/// A reference at point: a character, or an entity's name.
enum Reference {
    Char(char),
    Named(String),
}

/// The nodes of the document TEXT at top level, as libxml2 reads it with
/// xml.c's options; None when it is not well-formed.
#[must_use]
pub fn parse_document(text: &str) -> Option<Vec<Node>> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    if !text.chars().all(xml_char) {
        return None;
    }
    let mut reader = Reader { text, bytes: text.as_bytes(), at: 0, depth: 0, doc: Some(Doc::default()), top: true };
    reader.document().ok()
}

impl Reader<'_> {
    fn doc(&mut self) -> &mut Doc {
        self.doc.as_mut().expect("a document read")
    }

    fn at_end(&self) -> bool {
        self.at >= self.bytes.len()
    }

    /// PREFIX at point, passed; a Stop otherwise.
    fn expect(&mut self, prefix: &str) -> Step<()> {
        if !self.starts(prefix) {
            return Err(Stop::Declined);
        }
        self.at += prefix.len();
        Ok(())
    }

    /// Space at point, which must be there.
    fn required_space(&mut self) -> Step<()> {
        let start = self.at;
        self.skip_space();
        if self.at == start { Err(Stop::Declined) } else { Ok(()) }
    }

    /// F run over TEXT, with this read's document.
    fn nested<'a, T>(&mut self, text: &'a str, f: impl FnOnce(&mut Reader<'a>) -> Step<T>) -> Step<T> {
        self.note_consumed();
        let mut sub = Reader { text, bytes: text.as_bytes(), at: 0, depth: self.depth, doc: self.doc.take(), top: false };
        let result = f(&mut sub);
        self.doc = sub.doc.take();
        result
    }

    fn document(&mut self) -> Step<Vec<Node>> {
        if self.starts("<?xml") && self.bytes.get(5).copied().is_some_and(space) {
            self.xml_declaration()?;
        }
        let (mut nodes, mut doctype, mut root) = (Vec::new(), false, false);
        loop {
            self.skip_space();
            if self.at_end() {
                return if root { Ok(nodes) } else { Err(Stop::Declined) };
            }
            if self.starts("<!--") {
                nodes.push(self.comment()?);
            } else if self.starts("<?") {
                nodes.push(self.processing_instruction()?);
            } else if self.starts("<!DOCTYPE") && !doctype && !root {
                self.doctype()?;
                doctype = true;
                nodes.push(Node::Other);
            } else if self.starts("<") && !self.starts("<!") && !root {
                nodes.push(self.element()?);
                root = true;
            } else {
                return Err(Stop::Declined);
            }
        }
    }

    /// `=` and a quoted value made of what ACCEPT takes.
    fn declared_value(&mut self, accept: impl Fn(u8) -> bool) -> Step<String> {
        self.skip_space();
        self.expect("=")?;
        self.skip_space();
        let quote = self.peek()?;
        if quote != b'"' && quote != b'\'' {
            return Err(Stop::Declined);
        }
        self.at += 1;
        let start = self.at;
        while self.peek()? != quote {
            if !accept(self.peek()?) {
                return Err(Stop::Declined);
            }
            self.at += 1;
        }
        self.at += 1;
        Ok(self.text[start..self.at - 1].to_string())
    }

    fn xml_declaration(&mut self) -> Step<()> {
        self.at += 5;
        self.skip_space();
        self.expect("version")?;
        let version = self.declared_value(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))?;
        if !version.strip_prefix("1.").is_some_and(|minor| minor.bytes().all(|b| b.is_ascii_digit())) {
            return Err(Stop::Declined);
        }
        let mut spaced = self.at;
        self.skip_space();
        spaced = self.at - spaced;
        if self.starts("encoding") {
            if spaced == 0 {
                return Err(Stop::Declined);
            }
            self.at += "encoding".len();
            let name = self.declared_value(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))?;
            if !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                return Err(Stop::Declined);
            }
            spaced = self.at;
            self.skip_space();
            spaced = self.at - spaced;
        }
        if self.starts("standalone") {
            if spaced == 0 {
                return Err(Stop::Declined);
            }
            self.at += "standalone".len();
            let value = self.declared_value(|b| b.is_ascii_lowercase())?;
            match value.as_str() {
                "yes" => self.doc().standalone = true,
                "no" => {}
                _ => return Err(Stop::Declined),
            }
            self.skip_space();
        }
        self.expect("?>")
    }

    fn comment(&mut self) -> Step<Node> {
        self.at += "<!--".len();
        let len = self.text[self.at..].find("--").ok_or(Stop::Declined)?;
        let body = line_ends(&self.text[self.at..self.at + len]);
        self.at += len;
        self.expect("-->")?;
        Ok(Node::Comment(body))
    }

    fn processing_instruction(&mut self) -> Step<Node> {
        self.at += "<?".len();
        if self.name()?.eq_ignore_ascii_case("xml") {
            return Err(Stop::Declined);
        }
        if !self.starts("?>") {
            self.required_space()?;
            self.at += self.text[self.at..].find("?>").ok_or(Stop::Declined)?;
        }
        self.at += "?>".len();
        Ok(Node::Other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(name: &str, attrs: &[(&str, &str)], children: Vec<Node>) -> Node {
        Node::Element {
            name: name.to_string(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children,
        }
    }

    fn text(s: &str) -> Node {
        Node::Text(s.to_string())
    }

    #[test]
    fn a_stanza_reads_as_xml_el_builds_it() {
        let stanza = "<message from='a@b/c' type=\"chat\"><body>Hi &amp; bye&#33;</body>\r\n<x xmlns='urn:x'/></message>";
        assert_eq!(
            read_first_element(stanza),
            Read::Element(
                el("message", &[("from", "a@b/c"), ("type", "chat")],
                   vec![el("body", &[], vec![text("Hi & bye!")]), text("\n"), el("x", &[("xmlns", "urn:x")], vec![])]),
                stanza.len()
            )
        );
    }

    #[test]
    fn every_prefix_of_a_stanza_is_incomplete() {
        let stanza = "<iq id='1'><query xmlns='q'><item a='&lt;'>t<![CDATA[x<y]]>z</item><item/></query></iq>";
        for end in 1..stanza.len() {
            assert_eq!(read_first_element(&stanza[..end]), Read::Incomplete, "prefix {end}");
        }
        assert!(matches!(read_first_element(stanza), Read::Element(_, n) if n == stanza.len()));
    }

    #[test]
    fn cdata_is_a_child_of_its_own_with_the_text_after_it() {
        assert_eq!(
            read_first_element("<a>one<![CDATA[<two>]]>three<b/></a>"),
            Read::Element(el("a", &[], vec![text("one"), text("<two>three"), el("b", &[], vec![])]), 36)
        );
    }

    #[test]
    fn what_xml_el_reads_otherwise_is_declined() {
        for s in ["<a><!-- c --></a>", "<?xml version='1.0'?><a/>", "<a>&nbsp;</a>", "<a>&#0;</a>", "<a x='1'y='2'/>",
                  "<a x=1/>", "<a></b>", "<a x='1' x='2'/>", "<é/>", "<a>&amp</a>", "</a>", "<!DOCTYPE a><a/>"] {
            assert_eq!(read_first_element(s), Read::Declined, "{s}");
        }
    }

    #[test]
    fn nesting_past_the_limit_is_declined() {
        let deep = format!("{}{}", "<a>".repeat(MAX_DEPTH + 1), "</a>".repeat(MAX_DEPTH + 1));
        assert_eq!(read_first_element(&deep), Read::Declined);
        let fine = format!("{}{}", "<a>".repeat(MAX_DEPTH), "</a>".repeat(MAX_DEPTH));
        assert!(matches!(read_first_element(&fine), Read::Element(_, n) if n == fine.len()));
    }

    #[test]
    fn text_before_the_element_is_skipped_and_after_it_left() {
        assert_eq!(read_first_element("  <a/><b/>"), Read::Element(el("a", &[], vec![]), 6));
        assert_eq!(read_first_element("no tag"), Read::Incomplete);
    }
}

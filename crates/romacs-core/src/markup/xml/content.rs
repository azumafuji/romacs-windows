//! Content, named references, attribute values and namespace resolution.

use super::{Reader, Step, Reference, Stop, xml_char, MAX_ENTITY_DEPTH, predefined, Entity, Space, Doc, qname, Node, space};

impl Reader<'_> {
    /// The reference whose `&` is at point.
    pub(super) fn reference(&mut self) -> Step<Reference> {
        self.at += 1;
        if self.starts("#") {
            self.at += 1;
            let radix = if self.starts("x") {
                self.at += 1;
                16
            } else {
                10
            };
            let start = self.at;
            while self.bytes.get(self.at).is_some_and(|b| if radix == 16 { b.is_ascii_hexdigit() } else { b.is_ascii_digit() }) {
                self.at += 1;
            }
            let code = u32::from_str_radix(&self.text[start..self.at], radix).map_err(|_| Stop::Declined)?;
            self.expect(";")?;
            return char::from_u32(code).filter(|&c| xml_char(c)).map(Reference::Char).ok_or(Stop::Declined);
        }
        let name = self.name()?;
        self.expect(";")?;
        Ok(Reference::Named(name))
    }

    /// How far the document's own text was read: what amplification is
    /// measured against, so text not reached yet does not count.
    pub(super) fn note_consumed(&mut self) {
        if self.top {
            let at = self.at as u64;
            self.doc().consumed = at;
        }
    }

    /// Charge a reference to SIZE bytes of text at this point of the input.
    pub(super) fn charge(&mut self, size: u64) -> Step<()> {
        self.note_consumed();
        self.doc().charge(size)
    }

    /// Enter entity NAME, one level deeper; it must not be open already.
    pub(super) fn open_entity(&mut self, name: &str) -> Step<()> {
        let doc = self.doc();
        if doc.checking.len() >= MAX_ENTITY_DEPTH || doc.checking.iter().any(|open| open == name) {
            return Err(Stop::Declined);
        }
        doc.checking.push(name.to_string());
        Ok(())
    }

    /// Charge a reference to the checked entity NAME.
    fn charge_entity(&mut self, name: &str) -> Step<()> {
        let size = self.doc().expanded.get(name).copied().unwrap_or(0);
        self.charge(size)
    }

    /// Whether NAME may be referred to from an attribute value: it is an
    /// internal entity that expands to no `<` (`Ok(true)`), or undefined
    /// where that is no error (`Ok(false)`).
    pub(super) fn attribute_entity(&mut self, name: &str) -> Step<bool> {
        if predefined(name).is_some() {
            return Ok(true);
        }
        if self.doc().attribute_ok.contains(name) {
            self.charge_entity(name)?;
            return Ok(true);
        }
        let value = match self.doc().entities.get(name).cloned() {
            Some(Entity::Internal(value)) => value,
            Some(_) => return Err(Stop::Declined),
            None if self.doc().undefined_is_fatal() => return Err(Stop::Declined),
            None => return Ok(false),
        };
        self.open_entity(name)?;
        let before = self.doc().cost;
        let checked = self.nested(&value, |sub| {
            while !sub.at_end() {
                match sub.peek()? {
                    b'<' => return Err(Stop::Declined),
                    b'&' => {
                        if let Reference::Named(inner) = sub.reference()? {
                            sub.attribute_entity(&inner)?;
                        }
                    }
                    _ => {
                        let rest = &sub.text[sub.at..];
                        sub.at += rest.find(['<', '&']).unwrap_or(rest.len());
                    }
                }
            }
            Ok(())
        });
        self.doc().checking.pop();
        checked?;
        let doc = self.doc();
        let size = (doc.cost - before).saturating_add(value.len() as u64);
        doc.expanded.insert(name.to_string(), size);
        doc.attribute_ok.insert(name.to_string());
        self.charge(value.len() as u64)?;
        Ok(true)
    }

    /// The value of ATTRIBUTE of ELEMENT, from point to END, as `make_dom`
    /// reads it: the attribute's first node, so the text before its first
    /// entity reference, or that entity's unexpanded replacement text.
    pub(super) fn attribute_value(&mut self, element: &str, attribute: &str, end: usize) -> Step<String> {
        let mut value = String::new();
        let mut ended = false;
        while self.at < end {
            match self.bytes[self.at] {
                b'<' => return Err(Stop::Declined),
                b'&' => match self.reference()? {
                    Reference::Char(c) if !ended => value.push(c),
                    Reference::Char(_) => {}
                    Reference::Named(name) => {
                        if let Some(c) = predefined(&name) {
                            if !ended {
                                value.push(c);
                            }
                        } else {
                            let defined = self.attribute_entity(&name)?;
                            if !ended && value.is_empty() && defined
                                && let Some(Entity::Internal(text)) = self.doc().entities.get(&name) {
                                value.clone_from(text);
                            }
                            ended = true;
                        }
                    }
                },
                b'\r' | b'\n' | b'\t' => {
                    if self.bytes[self.at] == b'\r' && self.bytes.get(self.at + 1) == Some(&b'\n') {
                        self.at += 1;
                    }
                    self.at += 1;
                    if !ended {
                        value.push(' ');
                    }
                }
                _ => {
                    let rest = &self.text[self.at..end];
                    let len = rest.find(['<', '&', '\r', '\n', '\t']).unwrap_or(rest.len());
                    if !ended {
                        value.push_str(&rest[..len]);
                    }
                    self.at += len;
                }
            }
        }
        if self.doc().tokenized.contains(&format!("{element}\0{attribute}")) {
            value = value.split(' ').filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
        }
        Ok(value)
    }

    /// The name and attributes of the element whose start tag ended, once
    /// its attributes declare what they do: in a document, namespace
    /// declarations go, as does each prefix bound in scope, and xml:space
    /// takes effect.
    pub(super) fn resolve(&mut self, name: String, attrs: Vec<(String, String)>) -> (String, Vec<(String, String)>) {
        let Some(doc) = &mut self.doc else { return (name, attrs) };
        let declaration = |attr: &str| attr == "xmlns" || attr.starts_with("xmlns:");
        for (attr, value) in &attrs {
            if let Some(prefix) = attr.strip_prefix("xmlns:") {
                let reserved = matches!(value.as_str(), "http://www.w3.org/2000/xmlns/" | "http://www.w3.org/XML/1998/namespace");
                if !value.is_empty() && !reserved && !prefix.contains(':') && prefix != "xml" && prefix != "xmlns" {
                    *doc.prefixes.entry(prefix.to_string()).or_insert(0) += 1;
                    if let Some(open) = doc.declared.last_mut() {
                        open.push(prefix.to_string());
                    }
                }
            } else if attr == "xml:space" {
                let space = match value.as_str() {
                    "preserve" => Some(Space::Preserve),
                    "default" => Some(Space::Default),
                    _ => None,
                };
                if let (Some(space), Some(top)) = (space, doc.space.last_mut()) {
                    *top = space;
                }
            }
        }
        let local = |doc: &Doc, name: String| match qname(&name) {
            Some((prefix, local)) if doc.bound(prefix) => local.to_string(),
            _ => name,
        };
        let attrs = attrs.into_iter().filter(|(attr, _)| !declaration(attr)).map(|(attr, value)| (local(doc, attr), value)).collect();
        (local(doc, name), attrs)
    }

    /// The content of the element ELEMENT (its name as written and as
    /// resolved) through its end tag, or, with None, the whole text of an
    /// entity.
    pub(super) fn content(&mut self, element: Option<(&str, &str)>) -> Step<Vec<Node>> {
        let mut children = Vec::new();
        loop {
            match self.bytes.get(self.at) {
                None if element.is_none() => return Ok(children),
                None => return Err(Stop::Declined),
                Some(b'<') => {
                    if self.starts("</") {
                        let Some((raw, _)) = element else { return Err(Stop::Declined) };
                        self.end_tag(raw)?;
                        return Ok(children);
                    } else if self.starts("<!--") {
                        children.push(self.comment()?);
                    } else if self.starts("<![CDATA[") {
                        self.at += "<![CDATA[".len();
                        let len = self.text[self.at..].find("]]>").ok_or(Stop::Declined)?;
                        children.push(Node::Cdata(line_ends(&self.text[self.at..self.at + len])));
                        self.at += len + "]]>".len();
                    } else if self.starts("<?") {
                        children.push(self.processing_instruction()?);
                    } else if self.starts("<!") {
                        return Err(Stop::Declined);
                    } else {
                        children.push(self.element()?);
                    }
                }
                Some(b'&') => match self.reference()? {
                    Reference::Char(c) => push_text(&mut children, c.encode_utf8(&mut [0; 4])),
                    Reference::Named(name) => if let Some(c) = predefined(&name) { push_text(&mut children, c.encode_utf8(&mut [0; 4])) } else {
                        self.content_entity(&name)?;
                        children.push(Node::Other);
                    },
                },
                Some(_) => self.run(element.map(|(_, resolved)| resolved), &mut children)?,
            }
        }
    }

    /// Check that NAME, referred to from content, is well-balanced: its
    /// node stays a reference, as without NOENT.
    fn content_entity(&mut self, name: &str) -> Step<()> {
        if self.doc().content_ok.contains(name) {
            return self.charge_entity(name);
        }
        let value = match self.doc().entities.get(name).cloned() {
            Some(Entity::Internal(value)) => value,
            Some(Entity::Unparsed) => return Err(Stop::Declined),
            None if self.doc().undefined_is_fatal() => return Err(Stop::Declined),
            Some(Entity::External) | None => return Ok(()),
        };
        self.open_entity(name)?;
        let before = self.doc().cost;
        let checked = self.nested(&value, |sub| sub.content(None).map(|_| ()));
        self.doc().checking.pop();
        checked?;
        let doc = self.doc();
        let size = (doc.cost - before).saturating_add(value.len() as u64);
        doc.expanded.insert(name.to_string(), size);
        doc.content_ok.insert(name.to_string());
        self.charge(value.len() as u64)
    }

    /// The run of character data at point, in the element named ELEMENT
    /// whose content so far is CHILDREN: kept, unless it is the blank run
    /// NOBLANKS drops (parser.c areBlanks).
    fn run(&mut self, element: Option<&str>, children: &mut Vec<Node>) -> Step<()> {
        let rest = &self.text[self.at..];
        let len = rest.find(['<', '&']).unwrap_or(rest.len());
        let raw = &rest[..len];
        if raw.contains("]]>") {
            return Err(Stop::Declined);
        }
        self.at += len;
        let dropped = element.is_some_and(|name| self.are_blanks(raw, name, children));
        if !dropped {
            push_text(children, &line_ends(raw));
            if let Some(top) = self.doc().space.last_mut().filter(|top| **top == Space::Unset) {
                *top = Space::Text;
            }
        }
        Ok(())
    }

    fn are_blanks(&mut self, raw: &str, element: &str, children: &[Node]) -> bool {
        let is_text = |node: Option<&Node>| matches!(node, Some(Node::Text(_)));
        let next_is_tag = self.starts("<");
        let next_is_end = self.starts("</");
        let doc = self.doc();
        if matches!(doc.space.last(), None | Some(Space::Preserve | Space::Text)) || !raw.bytes().all(space) {
            return false;
        }
        match doc.mixed.get(element) {
            Some(&mixed) => !mixed,
            None => !(!next_is_tag || (children.is_empty() && next_is_end) || is_text(children.last()) || is_text(children.first())),
        }
    }
}

/// TEXT with its line ends LF (XML 1.0 2.11). An entity's literal keeps
/// what it holds, as in libxml2.
pub(super) fn line_ends(text: &str) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.to_string() }
}

/// TEXT added to the content CHILDREN, as a text node goes on growing.
fn push_text(children: &mut Vec<Node>, text: &str) {
    match children.last_mut() {
        Some(Node::Text(last)) => last.push_str(text),
        _ => children.push(Node::Text(text.to_string())),
    }
}

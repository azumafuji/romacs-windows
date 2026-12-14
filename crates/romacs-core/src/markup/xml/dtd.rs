//! The document type and its internal subset. External subsets stay unread.

use super::{Reader, Step, Stop, Entity, Reference, MAX_MODEL_DEPTH, xml_name_char};

impl Reader<'_> {
    /// A quoted literal, its text.
    fn literal(&mut self) -> Step<String> {
        let quote = self.peek()?;
        if quote != b'"' && quote != b'\'' {
            return Err(Stop::Declined);
        }
        let start = self.at + 1;
        let len = self.bytes[start..].iter().position(|&b| b == quote).ok_or(Stop::Declined)?;
        self.at = start + len + 1;
        Ok(self.text[start..start + len].to_string())
    }

    /// SYSTEM or PUBLIC at point, whose system literal is optional when
    /// declaring a notation: whether one was there.
    fn external_id(&mut self, notation: bool) -> Step<bool> {
        if self.starts("SYSTEM") {
            self.at += "SYSTEM".len();
            self.required_space()?;
            self.literal()?;
            return Ok(true);
        }
        if self.starts("PUBLIC") {
            self.at += "PUBLIC".len();
            self.required_space()?;
            let public = self.literal()?;
            let pubid = |b: u8| b.is_ascii_alphanumeric() || b" \r\n-'()+,./:=?;!*#@$_%".contains(&b);
            if !public.bytes().all(pubid) {
                return Err(Stop::Declined);
            }
            let before = self.at;
            self.skip_space();
            if notation && self.starts(">") {
                return Ok(true);
            }
            if self.at == before {
                return Err(Stop::Declined);
            }
            self.literal()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn doctype(&mut self) -> Step<()> {
        self.at += "<!DOCTYPE".len();
        self.required_space()?;
        self.name()?;
        self.skip_space();
        if self.external_id(false)? {
            self.doc().external = true;
        }
        self.skip_space();
        if self.starts("[") {
            self.at += 1;
            self.subset(true)?;
            self.skip_space();
        }
        self.expect(">")
    }

    /// Markup declarations up to `]` (INTERNAL), or to the end of a
    /// parameter entity's text.
    fn subset(&mut self, internal: bool) -> Step<()> {
        loop {
            self.skip_space();
            if self.at_end() {
                return if internal { Err(Stop::Declined) } else { Ok(()) };
            }
            if self.starts("]") && internal {
                self.at += 1;
                return Ok(());
            }
            if self.starts("%") {
                self.at += 1;
                let name = self.name()?;
                self.expect(";")?;
                match self.doc().parameters.get(&name).cloned() {
                    Some(Some(value)) => {
                        let open = format!("%{name}");
                        self.open_entity(&open)?;
                        self.charge(value.len() as u64)?;
                        let expanded = self.nested(&value, |sub| sub.subset(false));
                        self.doc().checking.pop();
                        expanded?;
                    }
                    _ => self.doc().external = true,
                }
            } else if self.starts("<!--") {
                self.comment()?;
            } else if self.starts("<?") {
                self.processing_instruction()?;
            } else if self.starts("<!ENTITY") {
                self.entity_declaration()?;
            } else if self.starts("<!ELEMENT") {
                self.element_declaration()?;
            } else if self.starts("<!ATTLIST") {
                self.attlist_declaration()?;
            } else if self.starts("<!NOTATION") {
                self.at += "<!NOTATION".len();
                self.required_space()?;
                self.name()?;
                self.required_space()?;
                if !self.external_id(true)? {
                    return Err(Stop::Declined);
                }
                self.skip_space();
                self.expect(">")?;
            } else {
                return Err(Stop::Declined);
            }
        }
    }

    fn entity_declaration(&mut self) -> Step<()> {
        self.at += "<!ENTITY".len();
        self.required_space()?;
        let parameter = self.starts("%");
        if parameter {
            self.at += 1;
            self.required_space()?;
        }
        let name = self.name()?;
        self.required_space()?;
        let entity = if self.external_id(false)? {
            let before = self.at;
            self.skip_space();
            if self.starts("NDATA") {
                if self.at == before || parameter {
                    return Err(Stop::Declined);
                }
                self.at += "NDATA".len();
                self.required_space()?;
                self.name()?;
                Entity::Unparsed
            } else {
                Entity::External
            }
        } else {
            let value = self.literal()?;
            Entity::Internal(self.nested(&value, Reader::entity_value)?)
        };
        self.skip_space();
        self.expect(">")?;
        let doc = self.doc();
        if parameter {
            let value = if let Entity::Internal(value) = entity { Some(value) } else { None };
            doc.parameters.entry(name).or_insert(value);
        } else {
            doc.entities.entry(name).or_insert(entity);
        }
        Ok(())
    }

    /// The literal at hand as an entity's replacement text.
    fn entity_value(&mut self) -> Step<String> {
        let mut value = String::new();
        while !self.at_end() {
            match self.peek()? {
                // A parameter entity declared here may not be referred to in
                // the internal subset; an undefined one ends the value.
                b'%' => {
                    self.at += 1;
                    let name = self.name()?;
                    self.expect(";")?;
                    if self.doc().parameters.contains_key(&name) {
                        return Err(Stop::Declined);
                    }
                    self.doc().external = true;
                    return Ok(value);
                }
                b'&' => {
                    let start = self.at;
                    match self.reference()? {
                        Reference::Char(c) => value.push(c),
                        Reference::Named(_) => value.push_str(&self.text[start..self.at]),
                    }
                }
                _ => {
                    let rest = &self.text[self.at..];
                    let len = rest.find(['%', '&']).unwrap_or(rest.len());
                    value.push_str(&rest[..len]);
                    self.at += len;
                }
            }
        }
        Ok(value)
    }

    fn element_declaration(&mut self) -> Step<()> {
        self.at += "<!ELEMENT".len();
        self.required_space()?;
        let name = self.name()?;
        self.required_space()?;
        let mixed = if self.starts("EMPTY") {
            self.at += "EMPTY".len();
            false
        } else if self.starts("ANY") {
            self.at += "ANY".len();
            true
        } else {
            self.content_model(1)?
        };
        self.skip_space();
        self.expect(">")?;
        self.doc().mixed.entry(name).or_insert(mixed);
        Ok(())
    }

    /// A parenthesized content model at DEPTH with its occurrence mark:
    /// whether it is mixed, that is, opens with #PCDATA, which only the
    /// whole model may.
    fn content_model(&mut self, depth: usize) -> Step<bool> {
        if depth > MAX_MODEL_DEPTH {
            return Err(Stop::Declined);
        }
        self.expect("(")?;
        self.skip_space();
        let mixed = self.starts("#PCDATA");
        if mixed {
            if depth > 1 {
                return Err(Stop::Declined);
            }
            self.at += "#PCDATA".len();
        } else {
            self.content_particle(depth)?;
        }
        let (mut separator, mut names) = (None, false);
        loop {
            self.skip_space();
            let next = self.peek()?;
            if next == b')' {
                break;
            }
            if !(next == b'|' || next == b',' && !mixed) || *separator.get_or_insert(next) != next {
                return Err(Stop::Declined);
            }
            self.at += 1;
            self.skip_space();
            if mixed {
                self.name()?;
                names = true;
            } else {
                self.content_particle(depth)?;
            }
        }
        self.at += 1;
        let mark = self.bytes.get(self.at).copied();
        if mixed {
            if mark == Some(b'*') {
                self.at += 1;
            } else if names {
                return Err(Stop::Declined);
            }
        } else if matches!(mark, Some(b'?' | b'*' | b'+')) {
            self.at += 1;
        }
        Ok(mixed)
    }

    fn content_particle(&mut self, depth: usize) -> Step<()> {
        if self.starts("(") {
            return self.content_model(depth + 1).map(|_| ());
        }
        self.name()?;
        if self.bytes.get(self.at).is_some_and(|b| matches!(b, b'?' | b'*' | b'+')) {
            self.at += 1;
        }
        Ok(())
    }

    /// An enumeration's parenthesized alternatives: Names under NOTATION,
    /// else Nmtokens.
    fn enumeration(&mut self, names: bool) -> Step<()> {
        self.expect("(")?;
        loop {
            self.skip_space();
            if names {
                self.name()?;
            } else {
                let rest = &self.text[self.at..];
                let len = rest.find(|c| !xml_name_char(c)).unwrap_or(rest.len());
                if len == 0 {
                    return Err(Stop::Declined);
                }
                self.at += len;
            }
            self.skip_space();
            match self.peek()? {
                b'|' => self.at += 1,
                b')' => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(Stop::Declined),
            }
        }
    }

    /// An attribute default: the references in it must stand, as a value's.
    fn default_value(&mut self) -> Step<()> {
        let value = self.literal()?;
        self.nested(&value, |sub| {
            while !sub.at_end() {
                match sub.peek()? {
                    b'<' => return Err(Stop::Declined),
                    b'&' => {
                        if let Reference::Named(name) = sub.reference()? {
                            sub.attribute_entity(&name)?;
                        }
                    }
                    _ => {
                        let rest = &sub.text[sub.at..];
                        sub.at += rest.find(['<', '&']).unwrap_or(rest.len());
                    }
                }
            }
            Ok(())
        })
    }

    fn attlist_declaration(&mut self) -> Step<()> {
        self.at += "<!ATTLIST".len();
        self.required_space()?;
        let element = self.name()?;
        loop {
            self.skip_space();
            if self.starts(">") {
                self.at += 1;
                return Ok(());
            }
            let attribute = self.name()?;
            self.required_space()?;
            let kind = if self.starts("(") { String::new() } else { self.name()? };
            match kind.as_str() {
                "CDATA" => {}
                "ID" | "IDREF" | "IDREFS" | "ENTITY" | "ENTITIES" | "NMTOKEN" | "NMTOKENS" | "" | "NOTATION" => {
                    if kind == "NOTATION" {
                        self.required_space()?;
                    }
                    if kind.is_empty() || kind == "NOTATION" {
                        self.enumeration(!kind.is_empty())?;
                    }
                    self.doc().tokenized.insert(format!("{element}\0{attribute}"));
                }
                _ => return Err(Stop::Declined),
            }
            self.required_space()?;
            if self.starts("#REQUIRED") {
                self.at += "#REQUIRED".len();
            } else if self.starts("#IMPLIED") {
                self.at += "#IMPLIED".len();
            } else {
                if self.starts("#FIXED") {
                    self.at += "#FIXED".len();
                    self.required_space()?;
                }
                self.default_value()?;
            }
            if !self.starts(">") {
                self.required_space()?;
            }
        }
    }
}

//! Expand Lisp patterns, compile queries on demand and combine fontification settings.
use super::{Fault, Kind, Leaf, Out, R, Value, native, ts};

/// `treesit_query_string_string`: STRING as a query string literal.
fn query_string(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![b'"'];
    for &c in bytes {
        match c {
            0 => out.extend_from_slice(b"\\0"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'"' | b'\\' => out.extend_from_slice(&[b'\\', c]),
            _ => out.push(c),
        }
    }
    out.push(b'"');
    out
}

/// A query's text: its bytes and whether a multibyte string supplied any.
#[derive(Default)]
struct Expanded {
    bytes: Vec<u8>,
    multibyte: bool,
}

impl Leaf<'_> {
    /// treesit-pattern-expand of PATTERN, appended to OUT.
    fn ts_expand_pattern(&mut self, pattern: Value, out: &mut Expanded) -> R<()> {
        if self.kind(pattern) == Kind::Symbol {
            let name = self.symbol_name(pattern)?;
            let keyword = match name.as_str() {
                ":anchor" => Some("."),
                ":?" => Some("?"),
                ":*" => Some("*"),
                ":+" => Some("+"),
                ":equal" | ":eq?" => Some("#eq?"),
                ":match" | ":match?" => Some("#match?"),
                ":pred" | ":pred?" => Some("#pred?"),
                _ => None,
            };
            if let Some(text) = keyword {
                out.bytes.extend_from_slice(text.as_bytes());
                return Ok(());
            }
        }
        let vector = self.kind(pattern) == Kind::Vector;
        if vector || self.pair(pattern).is_some() {
            out.bytes.push(if vector { b'[' } else { b'(' });
            let items = if vector { self.vector_values(pattern)? } else { self.ts_proper_list(pattern)? };
            for (i, item) in items.into_iter().enumerate() {
                if i > 0 { out.bytes.push(b' '); }
                self.ts_expand_pattern(item, out)?;
            }
            out.bytes.push(if vector { b']' } else { b')' });
            return Ok(());
        }
        if self.is_string(pattern) {
            let view = self.string_view(pattern)?;
            out.multibyte |= view.is_multibyte();
            let quoted = query_string(view.bytes());
            out.bytes.extend_from_slice(&quoted);
            return Ok(());
        }
        let printed = self.print_string(pattern, true, Value::TRUE, Value::NIL)?;
        let view = self.string_view(printed)?;
        out.multibyte |= view.is_multibyte();
        out.bytes.extend_from_slice(view.bytes());
        Ok(())
    }
    fn ts_expanded_value(&mut self, expanded: Expanded) -> Value {
        let multibyte = expanded.multibyte && !expanded.bytes.is_ascii();
        self.make_string(expanded.bytes, multibyte)
    }
    pub(crate) fn ts_pattern_expand(&mut self, pattern: Value) -> Out {
        let mut out = Expanded::default();
        self.ts_expand_pattern(pattern, &mut out)?;
        Ok(self.ts_expanded_value(out))
    }
    /// treesit-query-expand: the patterns of QUERY joined by spaces.
    fn ts_query_expand_bytes(&mut self, query: Value) -> R<Expanded> {
        let mut out = Expanded::default();
        let items = if self.kind(query) == Kind::Vector { self.vector_values(query)? } else { self.ts_proper_list(query)? };
        for (i, item) in items.into_iter().enumerate() {
            if i > 0 { out.bytes.push(b' '); }
            self.ts_expand_pattern(item, &mut out)?;
        }
        Ok(out)
    }
    pub(crate) fn ts_query_expand(&mut self, query: Value) -> Out {
        let out = self.ts_query_expand_bytes(query)?;
        Ok(self.ts_expanded_value(out))
    }

    pub(crate) fn ts_query_p(&self, object: Value) -> bool {
        matches!(self.ts(object), Some(ts::Object::Query(_))) || self.pair(object).is_some() || self.is_string(object)
    }

    /// SOURCE (a string, or a sexp expanded) compiled for LANGUAGE, or the
    /// `treesit-query-error` it signals.
    pub(super) fn ts_compile(&mut self, language: &native::Language, source: Value) -> R<std::sync::Arc<ts::Compiled>> {
        let expanded = if self.pair(source).is_some() { Some(self.ts_query_expand_bytes(source)?) } else { None };
        let text = match &expanded { Some(e) => std::borrow::Cow::Borrowed(&e.bytes[..]), None => self.string_bytes(source)?.into() };
        match self.vm.treesit_queries.compiled(language, &text) {
            Ok(compiled) => Ok(compiled),
            Err(error) => {
                // The signal names the text compiled: a sexp's expansion.
                let source = expanded.map_or(source, |e| self.ts_expanded_value(e));
                Err(self.ts_query_error(error, source))
            }
        }
    }
    /// The `treesit-query-error` for the compiler's ERROR in SOURCE.
    fn ts_query_error(&mut self, (offset, message): (u32, &'static str), source: Value) -> Fault {
        let data = [self.string(message), Value::expect_fixnum(i64::from(offset) + 1), source, self.string("Debug the query with `treesit-query-validate'")];
        self.ts_signal("treesit-query-error", &data)
    }
    /// The grammar of a query of LANGUAGE, remapped as GNU's
    /// `treesit_ensure_query_compiled` does.
    fn ts_query_language(&mut self, language: Value) -> R<native::Language> {
        let remapped = self.ts_remap(language)?;
        if self.kind(remapped) != Kind::Symbol {
            let message = self.string("Invalid language symbol");
            return Err(self.ts_signal("treesit-query-error", &[message, remapped]));
        }
        self.ts_language(remapped)
    }
    /// `treesit_ensure_query_compiled` for the compiled query QUERY.
    pub(super) fn ts_ensure_compiled(&mut self, query: Value) -> R<std::sync::Arc<ts::Compiled>> {
        let q = self.ts_query(query)?;
        if let Some(compiled) = &q.compiled {
            return Ok(compiled.clone());
        }
        let (language, source) = (q.language, q.source);
        let lang = self.ts_query_language(language)?;
        let compiled = self.ts_compile(&lang, source)?;
        if let ts::Object::Query(q) = self.ts_mut(query) {
            q.compiled = Some(compiled.clone());
        }
        Ok(compiled)
    }
    pub(crate) fn ts_query_compile(&mut self, language: Value, query: Value, eager: Value) -> Out {
        if !self.ts_query_p(query) {
            let predicate = self.intern("treesit-query-p");
            return Err(self.ts_wrong(predicate, query));
        }
        self.check_symbol(language)?;
        let compiled = if matches!(self.ts(query), Some(ts::Object::Query(_))) {
            query
        } else {
            self.ts_allocate(ts::Object::Query(ts::Query { language, source: query, compiled: None }))
        };
        if eager != Value::NIL {
            self.ts_ensure_compiled(compiled)?;
        }
        Ok(compiled)
    }
    pub(crate) fn ts_query_field(&mut self, query: Value, language: bool) -> Out {
        let q = self.ts_query(query)?;
        Ok(if language { q.language } else { q.source })
    }
    pub(crate) fn ts_query_eager(&mut self, query: Value) -> Out {
        Ok(Value::from_bool(self.ts_query(query)?.compiled.is_some()))
    }

    /// `romacs--treesit-query-combine`: one query of LANGUAGE holding the
    /// patterns of QUERIES in order, and the settings it stands for as
    /// `ts_fontify` takes them, each query's first pattern with the
    /// override in OVERRIDES beside it.
    pub(crate) fn ts_query_combine(&mut self, language: Value, queries: &[Value], overrides: &[Value]) -> Out {
        let mut text = Vec::new();
        let mut parts = Vec::with_capacity(queries.len());
        let mut spans = Vec::with_capacity(queries.len());
        let mut first = 0u32;
        for (&query, &overriding) in queries.iter().zip(overrides) {
            let compiled = self.ts_ensure_compiled(query)?;
            text.extend_from_slice(&compiled.text);
            text.push(b'\n');
            spans.push(self.cons(Value::expect_fixnum(first), overriding));
            first += compiled.query.pattern_count();
            parts.push(compiled);
        }
        let combined = if let [only] = queries {
            *only
        } else {
            self.ts_joined_query(language, &parts, &text)?
        };
        let spans = self.vector_from(spans);
        Ok(self.cons(combined, spans))
    }
    /// A query of LANGUAGE whose text is TEXT, PARTS's texts joined,
    /// compiled from PARTS (`query_memo::Memo::joined`).
    fn ts_joined_query(&mut self, language: Value, parts: &[std::sync::Arc<ts::Compiled>], text: &[u8]) -> Out {
        let grammar = self.ts_query_language(language)?;
        let outcome = self.vm.treesit_queries.joined(&grammar, parts, text);
        let source = self.ts_text_value(text);
        let compiled = outcome.map_err(|error| self.ts_query_error(error, source))?;
        Ok(self.ts_allocate(ts::Object::Query(ts::Query { language, source, compiled: Some(compiled) })))
    }
}

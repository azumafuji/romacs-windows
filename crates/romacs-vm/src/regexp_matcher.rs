//! Native callers that reuse compiled patterns across strings, lines and buffer positions.
use super::{Fault, Input, PatternId, STALE, SearchResult, Translation, chunked, register, syntax};
use crate::{Value, Vm, data::Object, prim};
use romacs_regex::{self as regex, MatchRegisters};

/// Register spans in string characters, omitting nonparticipating groups.
fn register_spans(registers: &MatchRegisters, input: &Input<'_>) -> crate::line_events::Registers {
    registers.start.iter().zip(&registers.end)
        .map(|(&a, &b)| Some((input.character(register(a)?), input.character(register(b)?))))
        .collect()
}

/// Patterns to test many strings, each found in the pattern cache once:
/// no Lisp runs between the tests, so the patterns, the current buffer's
/// syntax table and the case translation hold throughout. A pattern that
/// left the cache meanwhile is compiled again.
pub(crate) struct StringMatcher {
    sources: Vec<Value>,
    patterns: Vec<Option<PatternId>>,
    key: Translation,
    translation: Option<regex::CaseTranslation>,
    syntax: syntax::SyntaxSource,
}

#[derive(Clone, Copy)]
enum MatcherText<'a> {
    String(Value),
    Multibyte(&'a [u8]),
}

impl StringMatcher {
    fn new(sources: &[Value], key: Translation, translation: Option<regex::CaseTranslation>, syntax: syntax::SyntaxSource) -> Self {
        Self { sources: sources.to_vec(), patterns: vec![None; sources.len()], key, translation, syntax }
    }
}

impl Vm {
    /// PATTERNS (strings) to compile once each with TRANSLATION and test
    /// strings with [`Self::string_matcher_matches`]. None while
    /// `parse-sexp-lookup-properties' makes each string's own `syntax-table'
    /// properties part of its match: those strings take
    /// [`Self::string_match_no_data`].
    pub(crate) fn string_matcher(&mut self, patterns: &[Value], key: Translation, translation: Option<regex::CaseTranslation>)
        -> std::result::Result<Option<StringMatcher>, prim::Fault> {
        if self.string_syntax_properties() { return Ok(None); }
        let syntax = self.regexp_syntax(None).map_err(|fault| self.regexp_fault(fault))?;
        Ok(Some(StringMatcher::new(patterns, key, translation, syntax)))
    }

    /// A matcher for text that has no syntax properties of its own.
    pub(crate) fn plain_string_matcher(&mut self, patterns: &[Value], key: Translation,
                                       translation: Option<regex::CaseTranslation>)
        -> std::result::Result<StringMatcher, prim::Fault> {
        let syntax = self.regexp_syntax(Some(Value::NIL)).map_err(|fault| self.regexp_fault(fault))?;
        Ok(StringMatcher::new(patterns, key, translation, syntax))
    }

    /// Whether plain multibyte text matches every pattern, in order.
    pub(crate) fn string_matcher_matches_bytes(&mut self, matcher: &mut StringMatcher, bytes: &[u8])
        -> std::result::Result<bool, prim::Fault> {
        for i in 0..matcher.sources.len() {
            if self.string_matcher_search(matcher, i, MatcherText::Multibyte(bytes))?.is_none() { return Ok(false); }
        }
        Ok(true)
    }

    /// Whether `parse-sexp-lookup-properties' makes a string's own
    /// `syntax-table' properties part of what a regexp matches in it.
    pub(crate) fn string_syntax_properties(&self) -> bool {
        self.var(self.names["parse-sexp-lookup-properties"]) != Value::NIL
    }

    /// Whether each ASCII character is a word constituent in the current
    /// syntax table, as `\<' and `\b' read a string.
    pub(crate) fn ascii_word_syntax(&mut self) -> std::result::Result<[bool; 128], prim::Fault> {
        let source = self.regexp_syntax(None).map_err(|fault| self.regexp_fault(fault))?;
        let table = self.char_table_reader(source.table());
        Ok(std::array::from_fn(|c| table.get(u32::try_from(c).expect("an ASCII code")).is_ok_and(|entry| self.syntax_entry_class(entry) == regex::SyntaxClass::Word)))
    }

    /// Whether STRING matches every pattern of MATCHER, in order.
    pub(crate) fn string_matcher_matches(&mut self, matcher: &mut StringMatcher, string: Value) -> std::result::Result<bool, prim::Fault> {
        for i in 0..matcher.sources.len() {
            if self.string_matcher_search(matcher, i, MatcherText::String(string))?.is_none() { return Ok(false); }
        }
        Ok(true)
    }

    /// The groups, in character positions, of the first match of
    /// MATCHER's pattern I in STRING; None when it does not match.
    pub(crate) fn string_matcher_groups(&mut self, matcher: &mut StringMatcher, i: usize, string: Value)
        -> std::result::Result<Option<crate::line_events::Registers>, prim::Fault> {
        let Some(registers) = self.string_matcher_search(matcher, i, MatcherText::String(string))? else { return Ok(None) };
        let view = self.str_view(string).ok_or_else(|| prim::Fault::Wrong("stringp", string))?;
        let input = Input::new(view.bytes(), view.chars, view.is_multibyte());
        Ok(Some(register_spans(&registers, &input)))
    }

    fn string_matcher_search(&mut self, matcher: &mut StringMatcher, i: usize, text: MatcherText<'_>)
        -> std::result::Result<Option<MatchRegisters>, prim::Fault> {
        let id = self.string_matcher_pattern(matcher, i)?;
        let run = |vm: &mut Self| -> SearchResult<Option<MatchRegisters>> {
            let multibyte = match text {
                MatcherText::String(string) => vm.str_view(string).ok_or_else(|| Fault::Wrong("stringp", string))?.is_multibyte(),
                MatcherText::Multibyte(_) => true,
            };
            vm.regexp_aim(id, multibyte)?;
            let armed = vm.arm_regexp_quit();
            let bytes = match text {
                MatcherText::String(string) => vm.str_view(string).ok_or_else(|| Fault::Wrong("stringp", string))?.bytes(),
                MatcherText::Multibyte(bytes) => bytes,
            };
            let pattern = vm.regexp_cached(id)?;
            let syntax = syntax::VmSyntax::new(vm, matcher.syntax);
            let found = regex::re_search(pattern, bytes, 0, bytes.len().cast_signed(), &syntax, usize::MAX);
            vm.regexp_quit(armed)?;
            if regex::take_matcher_overflow() {
                return Err(Fault::Text("error", regex::MATCHER_OVERFLOW_MESSAGE.into()));
            }
            Ok(found.map(|(_, registers)| registers))
        };
        let found = if crate::host::inspect_enabled() { self.with_site_leaf(run) } else { run(self) };
        found.map_err(|fault| self.regexp_fault(fault))
    }

    fn string_matcher_pattern(&mut self, matcher: &mut StringMatcher, i: usize)
        -> std::result::Result<PatternId, prim::Fault> {
        let id = match matcher.patterns[i] {
            Some(id) if self.mutator_rest.regexp_cache.pattern(id).is_some() => id,
            _ => {
                let id = self.regexp_input(matcher.sources[i])
                    .and_then(|source| self.regexp_pattern(&source, false, matcher.key, || matcher.translation.clone(), &matcher.syntax))
                    .map_err(|fault| self.regexp_fault(fault))?;
                matcher.patterns[i] = Some(id);
                id
            }
        };
        Ok(id)
    }

    /// PATTERNS compiled for a search of multibyte text, each still cached:
    /// a compile that collects drops the table-bound patterns compiled
    /// before it, which compile again.
    fn regexp_compiled_all(&mut self, patterns: &[Input<'_>], source: &syntax::SyntaxSource) -> SearchResult<Vec<PatternId>> {
        for _ in 0..3 {
            let ids = patterns.iter().map(|p| self.regexp_compiled(p, true, false, false, source)).collect::<SearchResult<Vec<_>>>()?;
            if ids.iter().all(|&id| self.mutator_rest.regexp_cache.pattern(id).is_some()) {
                return Ok(ids);
            }
        }
        Err(Fault::Internal(STALE.into()))
    }

    /// Drop the patterns whose compilation read a table's content: a
    /// syntax table's (`used_syntax`) or a case table's (a completion
    /// translation, which folds by the canon table's effective ranges, its
    /// parents' included, and a syntax table may be one of those parents).
    /// Every other pattern reads the syntax table only while it matches,
    /// from the table current then. After `modify-syntax-entry`, as GNU's
    /// `clear_regexp_cache` (search.c) does for the syntax-bound ones, and
    /// after a collection, which may move the tables.
    pub(crate) fn forget_table_bound_patterns(&mut self) {
        self.mutator_rest.regexp_cache.retain(|e| e.syntax.is_none() && !matches!(e.translation, Translation::Completion(_)));
    }

    /// GNU `fast_looking_at` over the current buffer's accessible text, for
    /// each of PATTERNS: case-sensitive, current syntax, no match data. BODY
    /// gets a `BidiText` view, point's byte in it, and a matcher from a
    /// pattern's index and a byte of the text to the length of its match there.
    pub(crate) fn with_buffer_looking_at<T>(&mut self, patterns: &[Value],
        body: impl FnOnce(&dyn romacs_core::bidi::BidiText, usize, &mut dyn FnMut(usize, usize) -> Option<usize>) -> T) -> std::result::Result<T, prim::Fault> {
        let run = |vm: &mut Self| -> SearchResult<T> {
            let index = vm.buffer_index()?;
            if !matches!(vm.objects[index], Object::Buffer(_)) { return Err(Fault::Internal("multibyte buffer required".into())) }
            let patterns = patterns.iter().map(|&p| vm.regexp_input(p)).collect::<SearchResult<Vec<_>>>()?;
            let source = vm.regexp_syntax(None)?;
            let ids = vm.regexp_compiled_all(&patterns, &source)?;
            let index = vm.buffer_index()?;
            let Object::Buffer(b) = &vm.objects[index] else { return Err(Fault::Internal("multibyte buffer required".into())) };
            let accessible = b.accessible();
            let (low, high) = (accessible.start.0, accessible.end.0);
            let point = b.point.0.clamp(low, high) - low;
            let store_text = b.store_text();
            let bidi_text = chunked::StoreBidiText::new(store_text, low, high);
            let compiled = ids.iter().map(|&id| vm.regexp_cached(id)).collect::<SearchResult<Vec<_>>>()?;
            let syntax = syntax::VmSyntax::new(vm, source);
            let mut search = chunked::ChunkSearch::new(store_text, low, high, low + point);
            let mut cursor = store_text.cursor();
            let rebase = |base| syntax.set_base(base);
            let mut looks = |pattern: usize, at: usize| {
                search.overflow = false;
                let found = search.match_at(&mut cursor, compiled[pattern], &syntax, &rebase, low + at, high);
                (!search.overflow).then_some(found).flatten().map(|(end, _)| end - (low + at))
            };
            Ok(body(&bidi_text, point, &mut looks))
        };
        run(self).map_err(|fault| self.regexp_fault(fault))
    }

    /// Whether PATTERN matches somewhere in BYTES, GNU internal text:
    /// treesit.c's `fast_c_string_match` of a node type and its `#match?`
    /// `search_buffer` narrowed to a node. Case-sensitive, no match data.
    /// SPAN, a buffer and the byte BYTES start at, gives the search that
    /// buffer's syntax there; without it the current buffer's table holds.
    pub(crate) fn bytes_search(&mut self, pattern: Value, bytes: &[u8], multibyte: bool, span: Option<(Value, usize)>) -> std::result::Result<bool, prim::Fault> {
        let run = |vm: &mut Self| -> SearchResult<bool> {
            let pattern = vm.regexp_input(pattern)?;
            let source = match span {
                Some((buffer, base)) => vm.regexp_buffer_syntax(buffer, base)?,
                None => vm.regexp_syntax(None)?,
            };
            let id = vm.regexp_pattern(&pattern, false, Translation::None, || None, &source)?;
            vm.regexp_aim(id, multibyte)?;
            let compiled = vm.regexp_cached(id)?;
            let syntax = syntax::VmSyntax::new(vm, source);
            let found = regex::re_search(compiled, bytes, 0, bytes.len().cast_signed(), &syntax, usize::MAX).is_some();
            if regex::take_matcher_overflow() {
                return Err(Fault::Text("error", regex::MATCHER_OVERFLOW_MESSAGE.into()));
            }
            Ok(found)
        };
        run(self).map_err(|fault| self.regexp_fault(fault))
    }

    /// [`Self::string_match_no_data`]'s match, as its groups in character positions.
    pub(crate) fn string_match_groups(&mut self, pattern: Value, string: Value, key: Translation,
                                      translation: Option<regex::CaseTranslation>)
        -> std::result::Result<Option<crate::line_events::Registers>, prim::Fault> {
        Ok(self.string_search(pattern, string, key, translation)?
            .map(|(input, _, registers)| register_spans(&registers, &input)))
    }

    fn string_search(&mut self, pattern: Value, string: Value, key: Translation, translation: Option<regex::CaseTranslation>)
        -> std::result::Result<Option<(Input<'static>, usize, MatchRegisters)>, prim::Fault> {
        let run = |vm: &mut Self| -> SearchResult<Option<(Input<'static>, usize, MatchRegisters)>> {
            let pattern = vm.regexp_input(pattern)?;
            let input = vm.regexp_input(string)?;
            let source = vm.regexp_syntax(Some(string))?;
            let id = vm.regexp_pattern(&pattern, false, key, move || translation, &source)?;
            vm.regexp_aim(id, input.multibyte)?;
            let compiled = vm.regexp_cached(id)?;
            let syntax = syntax::VmSyntax::new(vm, source);
            let armed = vm.arm_regexp_quit();
            let found = regex::re_search(compiled, &input.bytes, 0, input.bytes.len().cast_signed(), &syntax, usize::MAX);
            vm.regexp_quit(armed)?;
            if regex::take_matcher_overflow() {
                return Err(Fault::Text("error", regex::MATCHER_OVERFLOW_MESSAGE.into()));
            }
            Ok(found.map(|(at, registers)| (input, at, registers)))
        };
        // A leaf reaches this search, and the matcher answers inspections.
        let found = if crate::host::inspect_enabled() { self.with_site_leaf(run) } else { run(self) };
        found.map_err(|fault| self.regexp_fault(fault))
    }

    /// The character where PATTERN, matched at character AT of STRING (byte
    /// `AT_BYTE`) and no earlier, ends; case-sensitive, without match data, as
    /// composite.c's `fast_looking_at` reads the string where it lies: a match
    /// costs what it reads, not the string.
    pub(crate) fn string_looking_at(&mut self, string: Value, pattern: Value, at: usize, at_byte: usize)
        -> std::result::Result<Option<usize>, prim::Fault> {
        let run = |vm: &mut Self| -> SearchResult<Option<usize>> {
            let pattern = vm.regexp_input(pattern)?;
            let source = vm.regexp_syntax(Some(string))?;
            let id = vm.regexp_pattern(&pattern, false, Translation::None, || None, &source)?;
            let multibyte = vm.regexp_subject(string)?.multibyte;
            vm.regexp_aim(id, multibyte)?;
            let compiled = vm.regexp_cached(id)?;
            let input = vm.regexp_subject(string)?;
            input.remember(at_byte, at);
            let syntax = syntax::VmSyntax::new(vm, source);
            let found = regex::re_match(compiled, &input.bytes, at_byte, input.bytes.len(), &syntax, usize::MAX);
            if regex::take_matcher_overflow() { return Ok(None); }
            Ok(found.map(|(end, _)| input.character(end)))
        };
        run(self).map_err(|fault| self.regexp_fault(fault))
    }
}

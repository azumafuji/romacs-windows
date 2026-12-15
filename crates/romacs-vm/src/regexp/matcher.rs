//! Native callers that reuse compiled patterns across strings, lines and buffer positions.
use super::{Fault, PatternId, STALE, SearchResult, Translation, chunked, plain::FileNamePattern, search, syntax};
use crate::{Value, Vm, line_events::Registers, lstring::OwnedStr, prim};
use romacs_regex::{self as regex, MatchRegisters};

#[derive(Clone, Copy)]
enum NativePattern {
    Cached(PatternId, Option<syntax::SyntaxSource>),
    FileName(usize),
}

/// Patterns to test many strings, each found in the pattern cache once:
/// no Lisp runs between the tests, so the patterns, the current buffer's
/// syntax table and the case translation hold throughout. A pattern that
/// left the cache meanwhile is compiled again.
pub(crate) struct StringMatcher {
    patterns: Vec<(Value, Option<PatternId>)>,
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
        Self { patterns: sources.iter().map(|&s| (s, None)).collect(), key, translation, syntax }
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
        for i in 0..matcher.patterns.len() {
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
        for i in 0..matcher.patterns.len() {
            if self.string_matcher_search(matcher, i, MatcherText::String(string))?.is_none() { return Ok(false); }
        }
        Ok(true)
    }

    /// The groups, in character positions, of the first match of
    /// MATCHER's pattern I in STRING; None when it does not match.
    pub(crate) fn string_matcher_groups(&mut self, matcher: &mut StringMatcher, i: usize, string: Value)
        -> std::result::Result<Option<crate::line_events::Registers>, prim::Fault> {
        let found = self.string_matcher_search(matcher, i, MatcherText::String(string))?;
        self.string_groups(found, string)
    }

    fn string_matcher_search(&mut self, matcher: &mut StringMatcher, i: usize, text: MatcherText<'_>)
        -> std::result::Result<Option<MatchRegisters>, prim::Fault> {
        let (source, slot) = &mut matcher.patterns[i];
        let id = match *slot {
            Some(id) if self.mutator_rest.regexp_cache.pattern(id).is_ok() => id,
            _ => {
                let id = self.regexp_input(*source)
                    .and_then(|pattern| self.regexp_pattern(&pattern, false, matcher.key, || matcher.translation.clone(), &matcher.syntax))
                    .map_err(|fault| self.regexp_fault(fault))?;
                *slot = Some(id);
                id
            }
        };
        let found = self.native_search(NativePattern::Cached(id, Some(matcher.syntax)), text)?;
        Ok(found.map(|(_, registers)| registers))
    }

    /// The matcher answers inspections with the calling leaf's frame.
    /// No Lisp runs while it borrows the subject or the compiled pattern.
    fn native_search(&mut self, pattern: NativePattern, text: MatcherText<'_>)
        -> std::result::Result<Option<(usize, MatchRegisters)>, prim::Fault> {
        let run = |vm: &mut Self| -> SearchResult<_> {
            let multibyte = match text {
                MatcherText::String(string) => vm.regexp_subject(string)?.multibyte,
                MatcherText::Multibyte(_) => true,
            };
            let source = match pattern {
                NativePattern::Cached(id, source) => {
                    vm.mutator_rest.regexp_cache.aim(id, multibyte)?;
                    source
                }
                NativePattern::FileName(slot) => {
                    vm.file_name_patterns.aim(slot, multibyte);
                    None
                }
            };
            let armed = vm.arm_regexp_quit();
            let bytes = match text {
                MatcherText::String(string) => vm.regexp_subject(string)?.bytes,
                MatcherText::Multibyte(bytes) => bytes,
            };
            let compiled = match pattern {
                NativePattern::Cached(id, _) => vm.mutator_rest.regexp_cache.pattern(id)?,
                NativePattern::FileName(slot) => vm.file_name_patterns.plain(slot).ok_or_else(|| Fault::Internal(STALE.into()))?,
            };
            let syntax = source.map(|source| syntax::VmSyntax::new(vm, source));
            let found = search::find(compiled, syntax::lookup(syntax.as_ref()), bytes, 0);
            vm.regexp_quit(armed)?;
            search::check_overflow()?;
            Ok(found)
        };
        let found = if crate::host::inspect_enabled() { self.with_site_leaf(run) } else { run(self) };
        found.map_err(|fault| self.regexp_fault(fault))
    }

    /// Excluded handlers can skip a search only for known plain patterns.
    pub(crate) fn file_name_pattern_cached(&self, pattern: Value) -> bool {
        let Some(view) = self.unexpanded_pattern(pattern) else { return false };
        self.file_name_patterns.find(view).and_then(|slot| self.file_name_patterns.plain(slot)).is_some()
            || self.mutator_rest.regexp_cache.find(view, false, Translation::None, None).is_some()
    }

    /// PATTERN as `find-file-name-handler` would keep it, for a search on
    /// another thread: it then matches alike under any table.
    pub(crate) fn table_free_pattern(&self, pattern: Value) -> Option<Box<regex::CompiledPattern>> {
        super::plain::table_free(&self.unexpanded_pattern(pattern)?)
    }

    fn file_name_slot(&mut self, pattern: Value) -> Option<usize> {
        let view = self.unexpanded_pattern(pattern)?;
        if let Some(slot) = self.file_name_patterns.find(view) { return Some(slot); }
        let entry = FileNamePattern::new(view)?;
        Some(self.file_name_patterns.insert(entry))
    }

    /// GNU `fast_string_match` for `find-file-name-handler`: return a byte
    /// offset, never touching the match data.
    pub(crate) fn file_name_match(&mut self, pattern: Value, string: Value) -> std::result::Result<Option<usize>, prim::Fault> {
        let Some(slot) = self.file_name_slot(pattern).filter(|&slot| self.file_name_patterns.plain(slot).is_some()) else {
            return self.string_match_no_data(pattern, string, Translation::None, None);
        };
        let found = self.native_search(NativePattern::FileName(slot), MatcherText::String(string))?;
        Ok(found.map(|(at, _)| at))
    }

    /// PATTERN against STRING with the translation KEY names, without
    /// touching the match data.
    pub(crate) fn string_match_no_data(&mut self, pattern: Value, string: Value, key: Translation,
                                       translation: Option<regex::CaseTranslation>) -> std::result::Result<Option<usize>, prim::Fault> {
        if self.str_view(string).is_none() { return Err(prim::Fault::Wrong("stringp", string)); }
        let pattern = if let Some(id) = self.regexp_plain_hit(pattern, false, key, None) {
            NativePattern::Cached(id, None)
        } else {
            self.string_pattern(pattern, string, key, translation)?
        };
        let found = self.native_search(pattern, MatcherText::String(string))?;
        Ok(found.map(|(at, _)| at))
    }

    /// PATTERN with the subject's own syntax properties.
    fn string_pattern(&mut self, pattern: Value, string: Value, key: Translation,
                      translation: Option<regex::CaseTranslation>) -> std::result::Result<NativePattern, prim::Fault> {
        let run = |vm: &mut Self| -> SearchResult<_> {
            let pattern = vm.regexp_input(pattern)?;
            vm.regexp_subject(string)?;
            let source = vm.regexp_syntax(Some(string))?;
            let id = vm.regexp_pattern(&pattern, false, key, || translation, &source)?;
            Ok(NativePattern::Cached(id, Some(source)))
        };
        run(self).map_err(|fault| self.regexp_fault(fault))
    }

    /// A native match's groups in character positions. Borrow the string
    /// only for a hit and convert nothing for an absent capture.
    fn string_groups(&self, found: Option<MatchRegisters>, string: Value) -> std::result::Result<Option<Registers>, prim::Fault> {
        let Some(registers) = found else { return Ok(None) };
        let view = self.str_view(string).ok_or_else(|| prim::Fault::Wrong("stringp", string))?;
        let mut position = search::string_positions(view, (0, 0));
        Ok(Some(super::registers::spans(&registers, &mut position).collect()))
    }

    /// PATTERNS compiled for a search of multibyte text, each still cached:
    /// a compile that collects drops the table-bound patterns compiled
    /// before it, which compile again.
    fn regexp_compiled_all(&mut self, patterns: &[OwnedStr], source: &syntax::SyntaxSource) -> SearchResult<Vec<PatternId>> {
        for _ in 0..3 {
            let ids = patterns.iter().map(|p| self.regexp_compiled(p, true, false, false, source)).collect::<SearchResult<Vec<_>>>()?;
            if ids.iter().all(|&id| self.mutator_rest.regexp_cache.pattern(id).is_ok()) {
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
            if !vm.current_text()?.multibyte() { return Err(Fault::Internal("multibyte buffer required".into())) }
            let patterns = patterns.iter().map(|&p| vm.regexp_input(p)).collect::<SearchResult<Vec<_>>>()?;
            let source = vm.regexp_syntax(None)?;
            let ids = vm.regexp_compiled_all(&patterns, &source)?;
            let index = vm.buffer_index()?;
            let text = vm.text_at(index)?;
            if !text.multibyte() { return Err(Fault::Internal("multibyte buffer required".into())) }
            let compiled = ids.iter().map(|&id| vm.mutator_rest.regexp_cache.pattern(id)).collect::<SearchResult<Vec<_>>>()?;
            let syntax = syntax::VmSyntax::new(vm, source);
            Ok(chunked::ChunkSearch::new(text).with_bidi(&compiled, &syntax, &|base| syntax.set_base(base), body))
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
            vm.mutator_rest.regexp_cache.aim(id, multibyte)?;
            let compiled = vm.mutator_rest.regexp_cache.pattern(id)?;
            let syntax = syntax::VmSyntax::new(vm, source);
            let found = search::find(compiled, &syntax, bytes, 0).is_some();
            search::check_overflow()?;
            Ok(found)
        };
        run(self).map_err(|fault| self.regexp_fault(fault))
    }

    /// [`Self::string_match_no_data`]'s match, as its groups in character positions.
    pub(crate) fn string_match_groups(&mut self, pattern: Value, string: Value, key: Translation,
                                      translation: Option<regex::CaseTranslation>)
        -> std::result::Result<Option<crate::line_events::Registers>, prim::Fault> {
        let pattern = self.string_pattern(pattern, string, key, translation)?;
        let found = self.native_search(pattern, MatcherText::String(string))?;
        self.string_groups(found.map(|(_, registers)| registers), string)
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
            vm.mutator_rest.regexp_cache.aim(id, multibyte)?;
            let compiled = vm.mutator_rest.regexp_cache.pattern(id)?;
            let input = vm.regexp_subject(string)?;
            let mut position = search::string_positions(input, (at_byte, at));
            let syntax = syntax::VmSyntax::new(vm, source);
            let found = regex::re_match(compiled, input.bytes, at_byte, input.bytes.len(), &syntax, usize::MAX);
            if regex::take_matcher_overflow() { return Ok(None); }
            Ok(found.map(|(end, _)| position(end)))
        };
        run(self).map_err(|fault| self.regexp_fault(fault))
    }
}

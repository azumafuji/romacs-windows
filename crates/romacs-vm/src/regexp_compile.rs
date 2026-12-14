//! Patterns compiled through the cache (search.c `compile_pattern`), and
//! `search-spaces-regexp`: GNU's regex compiler reads that string's
//! regexp in place of each run of spaces in a pattern (regex-emacs.c
//! `regex_compile`, `case ' '`), so here the pattern's text is expanded likewise
//! before it is compiled. The cache holds each pattern by the text it
//! compiled, which then names the variable's value too, as GNU keys its
//! cache by it; a lookup by a pattern's own text steps aside while the
//! expansion could change it (`unexpanded_pattern`).
use super::{CachedPattern, Fault, PatternId, SearchResult, Translation, search::Subject, syntax};
use crate::{Value, Vm, lstring::OwnedStr};
use romacs_regex::{self as regex, EmacsStr, EmacsText};

pub(super) struct Prepared {
    pub(super) id: PatternId,
    pub(super) source: Option<syntax::SyntaxSource>,
}

impl Vm {
    /// A cached pattern independent of syntax and category tables needs
    /// no syntax prepared for either a string or a buffer.
    pub(super) fn prepare_search(&mut self, pattern: Value, subject: Subject, posix: bool, multibyte: bool) -> SearchResult<Prepared> {
        let folded = self.regexp_case_fold()?;
        let key = if folded { Translation::Standard } else { Translation::None };
        let literal = matches!(subject, Subject::Literal(_));
        if !literal && let Some(id) = self.regexp_plain_hit(pattern, posix, key, Some(multibyte)) {
            return Ok(Prepared { id, source: None });
        }
        let source = match subject {
            Subject::String(string) => self.regexp_syntax(Some(string))?,
            Subject::Buffer(index) | Subject::Literal(index) => self.regexp_syntax_of(index, None)?,
        };
        let id = if literal {
            self.regexp_compiled_literal(pattern, multibyte, posix, folded, &source)?
        } else {
            self.regexp_compiled_string(pattern, multibyte, posix, folded, &source)?
        };
        Ok(Prepared { id, source: Some(source) })
    }
    /// PATTERN compiled, for the longest match when POSIX, with the
    /// TRANSLATION KEY names (built as TRANSLATION) for the syntax table
    /// SOURCE reads, its spaces read as `search-spaces-regexp` says: the
    /// cached one, or a new one cached in place of the least recently used.
    pub(super) fn regexp_pattern(&mut self, pattern: &OwnedStr, posix: bool, key: Translation,
                                 translation: impl FnOnce() -> Option<regex::CaseTranslation>, source: &syntax::SyntaxSource)
        -> SearchResult<PatternId> {
        let spaces = self.regexp_spaces(&pattern.bytes)?;
        let expanded = spaces.map(|spaces| expand_spaces(&pattern.bytes, spaces)).transpose()
            .map_err(|message| Fault::Text("invalid-regexp", message.to_string()))?.flatten();
        let text = EmacsStr::new(expanded.as_deref().unwrap_or(&pattern.bytes), pattern.multibyte);
        self.regexp_pattern_text(text, posix, key, translation, source)
    }

    /// `regexp_pattern` of PATTERN's text as it is, which the cache keys.
    fn regexp_pattern_text(&mut self, pattern: EmacsStr<'_>, posix: bool, key: Translation,
                           translation: impl FnOnce() -> Option<regex::CaseTranslation>, source: &syntax::SyntaxSource)
        -> SearchResult<PatternId> {
        let table = source.table();
        let cache = &mut self.mutator_rest.regexp_cache;
        if let Some(slot) = cache.find(pattern, posix, key, Some(table))
            && let Some(id) = cache.touch(slot, None) {
            return Ok(id);
        }
        let mut compiled = regex::regex_compile_lisp_with_translation(
            &pattern, posix, translation(),
        ).map_err(|e| Fault::Text("invalid-regexp", e.to_string()))?;
        compiled.rebind_syntax_table(&syntax::VmSyntax::new(self, *source));
        let entry = CachedPattern { multibyte: pattern.is_multibyte(), posix, translation: key, syntax: compiled.used_syntax().then_some(table),
            reads_lookup: compiled.reads_lookup(), compiled: Box::new(compiled), used: 0, serial: 0 };
        Ok(self.mutator_rest.regexp_cache.insert(pattern.emacs_bytes(), entry))
    }

    /// `search-spaces-regexp`'s text in the current buffer when it is a
    /// string (GNU's STRINGP: any other value is nil), read only for a
    /// PATTERN with a space.
    fn regexp_spaces(&mut self, pattern: &[u8]) -> SearchResult<Option<&[u8]>> {
        if !pattern.contains(&b' ') { return Ok(None); }
        let [value] = self.search_values(|slots| &mut slots.spaces)?;
        Ok(self.str_view(value).map(|view| view.bytes))
    }

    /// Look up the pattern by its own bytes only when a space cannot
    /// expand under `search-spaces-regexp` in the current buffer.
    #[inline]
    pub(super) fn unexpanded_pattern(&self, pattern: Value) -> Option<EmacsStr<'_>> {
        let view = self.str_view(pattern)?;
        let plain = !view.bytes.contains(&b' ') || self.mutator_rest.regexp_cache.slots.as_ref()
            .and_then(|slots| self.read_places(&slots.spaces))
            .is_some_and(|[value]| self.str_view(value).is_none());
        plain.then(|| EmacsStr::new(view.bytes, view.multibyte))
    }

    #[inline]
    pub(super) fn regexp_plain_hit(&mut self, pattern: Value, posix: bool, key: Translation, target: Option<bool>) -> Option<PatternId> {
        let slot = self.mutator_rest.regexp_cache.find(self.unexpanded_pattern(pattern)?, posix, key, None)?;
        self.mutator_rest.regexp_cache.touch(slot, target)
    }

    /// PATTERN for a search of MULTIBYTE text, for the longest match when
    /// POSIX, case-folded with the standard table when FOLDED, from the
    /// pattern cache.
    pub(super) fn regexp_compiled(
        &mut self,
        pattern: &OwnedStr,
        multibyte: bool,
        posix: bool,
        folded: bool,
        source: &syntax::SyntaxSource,
    ) -> SearchResult<PatternId> {
        // The translation is built only for a pattern the cache lacks: the
        // standard one is a 256-entry table.
        let key = if folded { Translation::Standard } else { Translation::None };
        let id = self.regexp_pattern(pattern, posix, key, || folded.then(regex::CaseTranslation::standard), source)?;
        self.mutator_rest.regexp_cache.aim(id, multibyte)?;
        Ok(id)
    }
    /// `regexp_compiled` of the string PATTERN, which a cached pattern
    /// answers from the string's own bytes; only a miss copies them.
    pub(super) fn regexp_compiled_string(
        &mut self,
        pattern: Value,
        multibyte: bool,
        posix: bool,
        folded: bool,
        source: &syntax::SyntaxSource,
    ) -> SearchResult<PatternId> {
        let key = if folded { Translation::Standard } else { Translation::None };
        let slot = self.unexpanded_pattern(pattern)
            .and_then(|view| self.mutator_rest.regexp_cache.find(view, posix, key, Some(source.table())));
        if let Some(id) = slot.and_then(|slot| self.mutator_rest.regexp_cache.touch(slot, Some(multibyte))) {
            return Ok(id);
        }
        let pattern = self.regexp_input(pattern)?;
        self.regexp_compiled(&pattern, multibyte, posix, folded, source)
    }

    /// The compiled pattern that matches exactly STRING: `search_command`
    /// with RE false is the same search over STRING quoted, which matches
    /// where the literal does, with the same folding, and reads no
    /// `search-spaces-regexp` (GNU's `search_buffer_non_re`).
    pub(super) fn regexp_compiled_literal(&mut self, string: Value, multibyte: bool, posix: bool, folded: bool, source: &syntax::SyntaxSource)
        -> SearchResult<PatternId> {
        let mut quoted = std::mem::take(&mut self.mutator_rest.regexp_cache.quoted);
        quoted.clear();
        let view = self.regexp_subject(string)?;
        for &byte in view.bytes() {
            if b"[*.\\?+^$".contains(&byte) {
                quoted.push(b'\\');
            }
            quoted.push(byte);
        }
        let pattern_multibyte = view.is_multibyte();
        let key = if folded { Translation::Standard } else { Translation::None };
        let quoted_input = EmacsStr::new(&quoted, pattern_multibyte);
        let compiled = self.regexp_pattern_text(quoted_input, posix, key, || folded.then(regex::CaseTranslation::standard), source)
            .and_then(|id| self.mutator_rest.regexp_cache.aim(id, multibyte).map(|()| id));
        self.mutator_rest.regexp_cache.quoted = quoted;
        compiled
    }
}

/// The longest text an expansion makes: GNU's compiler signals
/// "Regular expression too big" past `MAX_BUF_SIZE` bytes of compiled
/// pattern, which a pattern's text this long fills (a literal compiles to
/// about a byte a character). An expansion stops at it, however long
/// SPACES or many the runs.
const EXPANSION_MAX: usize = 1 << 15;

/// PATTERN with each run of spaces the regexp compiler reads as a token
/// replaced by SPACES (cut at a NUL, as GNU reads it as a C string), as
/// GNU's compiler reads SPACES in their place (`splice`). A run before a
/// repetition (`*`, `+`, `?`, `\{`) stays, and so does a space in a
/// bracket expression or escaped. None when no run is replaced; the
/// compiler's message when SPACES ends in a lone backslash or the
/// expansion grows past [`EXPANSION_MAX`].
pub(crate) fn expand_spaces(pattern: &[u8], spaces: &[u8]) -> Result<Option<Vec<u8>>, &'static str> {
    let spliced = splice(&spaces[..spaces.iter().position(|&b| b == 0).unwrap_or(spaces.len())]);
    let (mut out, mut copied, mut i) = (Vec::new(), 0, 0);
    while i < pattern.len() {
        i = match pattern[i] {
            b' ' => {
                let end = i + pattern[i..].iter().take_while(|&&b| b == b' ').count();
                if !repetition_at(pattern, end) {
                    let spaces = spliced.as_deref().map_err(|&message| message)?;
                    let (before, after) = (i > 0 && pattern[i - 1] == b'$', pattern.get(end) == Some(&b'^'));
                    let parts: [&[u8]; 4] = [&pattern[copied..i], if before { SEPARATE } else { b"" }, spaces,
                                             if after { SEPARATE } else { b"" }];
                    if out.len() + parts.iter().map(|part| part.len()).sum::<usize>() > EXPANSION_MAX {
                        return Err("Regular expression too big");
                    }
                    for part in parts { out.extend_from_slice(part); }
                    copied = end;
                }
                end
            }
            b'[' => bracket_end(pattern, i + 1),
            b'\\' => escape_end(pattern, i + 1),
            _ => i + 1,
        };
    }
    if copied == 0 { return Ok(None); }
    if out.len() + pattern.len() - copied > EXPANSION_MAX { return Err("Regular expression too big"); }
    out.extend_from_slice(&pattern[copied..]);
    Ok(Some(out))
}

/// An empty group, which keeps a `$` before a run and a `^` after it the
/// literals GNU reads them as there (a run, even one read as nothing,
/// stands between them and the pattern's end or start).
const SEPARATE: &[u8] = b"\\(?:\\)";

/// SPACES as a pattern reads it in place of a run: raw, so a group in it
/// is numbered and an alternative in it alternates in the pattern, but
/// for a `^` that begins it and an unescaped `$` that ends it, which GNU
/// reads as anchors at the ends of SPACES as at a pattern's
/// (`regex_compile`'s `p == pattern + 1` and `p == pend`): each kept an
/// anchor in a shy group of its own. A lone backslash ending it is GNU's
/// "Trailing backslash".
fn splice(spaces: &[u8]) -> Result<Vec<u8>, &'static str> {
    let trailing = spaces.iter().rev().take_while(|&&b| b == b'\\').count();
    if trailing % 2 == 1 { return Err("Trailing backslash"); }
    let rest = spaces.strip_prefix(b"^");
    let body = rest.unwrap_or(spaces);
    let escapes = body.iter().rev().skip(1).take_while(|&&b| b == b'\\').count();
    let end = body.last() == Some(&b'$') && escapes % 2 == 0;
    let mut out = Vec::with_capacity(spaces.len() + 14);
    if rest.is_some() { out.extend_from_slice(b"\\(?:^\\)"); }
    out.extend_from_slice(if end { &body[..body.len() - 1] } else { body });
    if end { out.extend_from_slice(b"\\(?:$\\)"); }
    Ok(out)
}

/// Whether a repetition operator starts at AT, which a run of spaces
/// before it keeps the spaces literal for.
fn repetition_at(pattern: &[u8], at: usize) -> bool {
    match pattern.get(at) {
        Some(b'*' | b'+' | b'?') => true,
        Some(b'\\') => pattern.get(at + 1) == Some(&b'{'),
        _ => false,
    }
}

/// The end of the escape whose backslash ends before AT: the character
/// after it, two after `\s`, `\S`, `\c`, `\C` and `\_`, and an interval
/// `\{...\}` to its `\}`.
fn escape_end(pattern: &[u8], at: usize) -> usize {
    let len = pattern.len();
    match pattern.get(at) {
        None => len,
        Some(b's' | b'S' | b'c' | b'C' | b'_') => (at + 2).min(len),
        Some(b'{') => pattern[at..].windows(2).position(|w| w == b"\\}").map_or(len, |p| at + p + 2),
        Some(_) => at + 1,
    }
}

/// The end of the bracket expression whose `[` ends before AT, as GNU's
/// compiler reads one: a leading `^`, a first `]` taken as itself, a
/// `[:class:]` skipped whole, a range's end taken as itself.
fn bracket_end(pattern: &[u8], at: usize) -> usize {
    let len = pattern.len();
    let mut i = at + usize::from(pattern.get(at) == Some(&b'^'));
    let first = i;
    while i < len {
        if pattern[i..].starts_with(b"[:")
            && let Some(close) = pattern[i + 2..].windows(2).position(|w| w == b":]") {
            i += 2 + close + 2;
            continue;
        }
        if pattern[i] == b']' && i != first { return i + 1; }
        i += 1;
        if pattern.get(i) == Some(&b'-') && pattern.get(i + 1) != Some(&b']') { i += 2; }
    }
    len
}

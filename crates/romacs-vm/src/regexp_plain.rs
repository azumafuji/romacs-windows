//! The independent cache of file name patterns that survive a collection.
use romacs_regex::{self as regex, EmacsStr, EmacsText};

/// The compiled patterns `find-file-name-handler` matches file names with,
/// kept apart from the mutators' pattern caches. Every file primitive walks
/// `file-name-handler-alist`, and a pattern that left a mutator's cache (a
/// parked turn's cache empties at every collection) costs a compile
/// per pattern per walk. Only a pattern that reads no syntax or category
/// table is kept: it holds no Value, so collections leave it alone. An
/// entry is found by the pattern's text, so a changed alist or an `aset`
/// pattern needs no invalidation; the table empties when it is full.
#[derive(Default)]
pub(crate) struct FileNamePatterns {
    entries: Vec<FileNamePattern>,
}

impl FileNamePatterns {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn find(&self, view: EmacsStr<'_>) -> Option<usize> {
        self.entries.iter().position(|e| e.multibyte == view.is_multibyte() && *e.bytes == *view.emacs_bytes())
    }

    pub(super) fn insert(&mut self, entry: FileNamePattern) -> usize {
        if self.entries.len() >= FILE_NAME_PATTERNS { self.entries.clear(); }
        self.entries.push(entry);
        self.entries.len() - 1
    }

    pub(super) fn plain(&self, slot: usize) -> Option<&regex::CompiledPattern> {
        match &self.entries[slot].kept {
            KeptPattern::Plain(pattern) => Some(pattern),
            KeptPattern::Lookup => None,
        }
    }

    pub(super) fn aim(&mut self, slot: usize, multibyte: bool) {
        let KeptPattern::Plain(pattern) = &mut self.entries[slot].kept else { unreachable!("plain pattern required") };
        pattern.set_target_multibyte(multibyte);
    }
}

pub(super) struct FileNamePattern {
    bytes: Box<[u8]>,
    multibyte: bool,
    kept: KeptPattern,
}

enum KeptPattern {
    Plain(Box<regex::CompiledPattern>),
    Lookup,
}

#[cfg(test)]
thread_local! {
    /// Compilations [`FileNamePattern::compile`] performed.
    pub(super) static FILE_NAME_COMPILED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The patterns [`FileNamePatterns`] keeps before it empties.
const FILE_NAME_PATTERNS: usize = 64;

impl FileNamePattern {
    /// Remember a table-dependent pattern too so future walks can go
    /// straight to the ordinary cache. Invalid patterns signal there.
    pub(super) fn compile(pattern: EmacsStr<'_>) -> Option<Self> {
        #[cfg(test)]
        FILE_NAME_COMPILED.with(|c| c.set(c.get() + 1));
        let compiled = regex::regex_compile_lisp_with_translation(&pattern, false, None).ok()?;
        let kept = if compiled.reads_lookup() || compiled.used_syntax() {
            KeptPattern::Lookup
        } else {
            KeptPattern::Plain(Box::new(compiled))
        };
        Some(Self { bytes: pattern.emacs_bytes().into(), multibyte: pattern.is_multibyte(), kept })
    }
}

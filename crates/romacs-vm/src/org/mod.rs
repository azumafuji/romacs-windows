//! Native pure-Rust Org-mode parser, O(log N) augmented structural index,
//! and single-pass fontifier.
//!
//! Every position is a byte offset into the buffer text. Zero `unsafe`, zero
//! Lisp `Value` references, and zero full-buffer string copies during indexing.
#![forbid(unsafe_code)]

pub(crate) mod elements;
pub(crate) mod fontify;
pub(crate) mod fontify_runs;
pub(crate) mod index;
mod index_scan;
pub(crate) mod objects;
mod objects_scan;
mod planning;
pub(crate) mod presentation;
pub(crate) mod scanner;
pub(crate) mod scanner_cache;
mod scanner_lists;

#[cfg(test)]
mod org_tests;
#[cfg(test)]
mod presentation_tests;

pub(crate) use fontify::fontify_runs_in_polled;
pub(crate) use fontify_runs::{FaceKind, LinkSpan, OrgRun, RunFlags, SrcBlockSpan};
pub(crate) use index::{HeadingInfo, Index};
pub(crate) use presentation::PresentationSpan;
#[cfg(test)]
pub(crate) use elements::{CheckboxState, ElementKind, GreaterBlockKind, IndexedBlockKind, ListKind};
#[cfg(test)]
pub(crate) use fontify::fontify_runs;
#[cfg(test)]
pub(crate) use index::{Anchor, OrgSummary};
#[cfg(test)]
pub(crate) use objects::{EmphasisKind, LinkKind, ObjectKind, TimestampKind, object_at, parse_objects};
#[cfg(test)]
pub(crate) use scanner::{element_at, element_chain_at, parse_elements, parse_section};

/// Returned by pure Org scanners when a pending quit (`C-g`) interrupts a scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OrgInterrupted;

/// Periodic `NativeStop` checker for pure Org scanner loops (stride 256).
#[derive(Clone, Copy)]
pub(crate) struct OrgPoll<'a> {
    stop: Option<&'a crate::quit::NativeStop>,
    steps: u32,
}

impl<'a> OrgPoll<'a> {
    #[inline]
    pub(crate) const fn new(stop: Option<&'a crate::quit::NativeStop>) -> Self {
        Self { stop, steps: 0 }
    }

    #[inline]
    pub(crate) fn tick(&mut self) -> Result<(), OrgInterrupted> {
        self.steps = self.steps.wrapping_add(1);
        if self.steps.is_multiple_of(256) && self.stop.is_some_and(crate::quit::NativeStop::due) {
            return Err(OrgInterrupted);
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn check(&self) -> Result<(), OrgInterrupted> {
        if self.stop.is_some_and(crate::quit::NativeStop::due) {
            return Err(OrgInterrupted);
        }
        Ok(())
    }
}

/// Fontification toggle bitflags read once from buffer-local Lisp variables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FontifyOptions(u16);

impl FontifyOptions {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const HIDE_LEADING_STARS: Self = Self(1 << 0);
    pub(crate) const HIDE_EMPHASIS_MARKERS: Self = Self(1 << 1);
    pub(crate) const LINK_DESCRIPTIVE: Self = Self(1 << 2);
    pub(crate) const FONTIFY_QUOTE_AND_VERSE: Self = Self(1 << 3);
    pub(crate) const FONTIFY_DONE_HEADLINE: Self = Self(1 << 4);
    pub(crate) const FONTIFY_TODO_HEADLINE: Self = Self(1 << 5);
    pub(crate) const FONTIFY_WHOLE_HEADING_LINE: Self = Self(1 << 6);
    pub(crate) const FONTIFY_WHOLE_BLOCK_DELIMITER: Self = Self(1 << 7);
    /// Also report [`PresentationSpan`]s for Org's built-in display.
    pub(crate) const PRESENTATION: Self = Self(1 << 8);

    #[inline]
    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub(crate) const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }
}

impl Default for FontifyOptions {
    fn default() -> Self {
        Self::LINK_DESCRIPTIVE.union(Self::FONTIFY_WHOLE_BLOCK_DELIMITER)
    }
}

/// Buffer-local Org syntax and fontification options read once from Lisp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) todo_keywords: Vec<String>,
    pub(crate) done_keywords: Vec<String>,
    pub(crate) link_types: Vec<String>,
    pub(crate) options: FontifyOptions,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            todo_keywords: vec!["TODO".to_owned()],
            done_keywords: vec!["DONE".to_owned()],
            link_types: [
                "http", "https", "file", "mailto", "ftp", "news", "elisp", "shell", "help", "info",
                "id", "docview", "gnus", "irc", "doi", "bbdb", "bibtex",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            options: FontifyOptions::default(),
        }
    }
}

impl Config {
    /// True when `proto` matches one of `self.link_types` (ASCII case-sensitive, as in Org).
    #[inline]
    pub(crate) fn has_link_type(&self, proto: &[u8]) -> bool {
        self.link_types.iter().any(|t| t.as_bytes() == proto)
    }

    #[inline]
    pub(crate) const fn hide_leading_stars(&self) -> bool {
        self.options.contains(FontifyOptions::HIDE_LEADING_STARS)
    }

    #[inline]
    pub(crate) const fn hide_emphasis_markers(&self) -> bool {
        self.options.contains(FontifyOptions::HIDE_EMPHASIS_MARKERS)
    }

    #[inline]
    pub(crate) const fn link_descriptive(&self) -> bool {
        self.options.contains(FontifyOptions::LINK_DESCRIPTIVE)
    }

    #[inline]
    pub(crate) const fn fontify_quote_and_verse_blocks(&self) -> bool {
        self.options.contains(FontifyOptions::FONTIFY_QUOTE_AND_VERSE)
    }

    #[inline]
    pub(crate) const fn fontify_done_headline(&self) -> bool {
        self.options.contains(FontifyOptions::FONTIFY_DONE_HEADLINE)
    }

    #[inline]
    pub(crate) const fn fontify_todo_headline(&self) -> bool {
        self.options.contains(FontifyOptions::FONTIFY_TODO_HEADLINE)
    }

    #[inline]
    pub(crate) const fn fontify_whole_heading_line(&self) -> bool {
        self.options.contains(FontifyOptions::FONTIFY_WHOLE_HEADING_LINE)
    }

    #[inline]
    pub(crate) const fn fontify_whole_block_delimiter(&self) -> bool {
        self.options.contains(FontifyOptions::FONTIFY_WHOLE_BLOCK_DELIMITER)
    }

    #[inline]
    pub(crate) const fn presentation(&self) -> bool {
        self.options.contains(FontifyOptions::PRESENTATION)
    }
}

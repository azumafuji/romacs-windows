//! The file heap where there is no fork: never started.
//!
//! What it is for is a cheap fork (`file_heap.rs`), and Windows has none.
//! `start` refuses, with the process as it was, and the rest answers as
//! everywhere for a heap that is off. `lazily` is absent: it takes a fork to
//! run, which no caller here can have.
//!
//! The types are those of `file_heap.rs`, field for field.

const PAGE: usize = 4096;
/// `ERROR_NOT_SUPPORTED`.
const NOT_SUPPORTED: i32 = 50;

/// Why the file heap did not start. Each leaves the process as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It has started already: never, here.
    Started,
    /// The length is not whole pages.
    Range,
    /// The step the system cannot do, and its error.
    System(&'static str, i32),
    /// jemalloc would not make the arena, or bind the calling thread to it: never, here.
    Arena(i32),
}

/// What a fold copied into the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fold {
    pub pages: usize,
    pub runs: usize,
}

/// The heap's counts: all zero, for a heap that is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub mapped: usize,
    pub folds: u64,
    pub folded_pages: u64,
    pub punched: u64,
    pub kept: u64,
    pub readers: usize,
    pub lazy_forks: u64,
    pub plain_forks: u64,
    pub failed_folds: u64,
    pub outside: u64,
}

/// Whether the file heap serves this process: no.
#[must_use]
pub fn active() -> bool {
    false
}

/// Whether AT lies in the range the file heap has handed out: no.
#[must_use]
pub fn owns(_at: usize) -> bool {
    false
}

/// Refuse to start the file heap over LEN bytes.
///
/// # Errors
/// `Refused`, always, with the process as it was: the length is not whole
/// pages, or the system has no fork for the heap to serve.
pub fn start(len: usize) -> Result<(), Refused> {
    if len == 0 || !len.is_multiple_of(PAGE) {
        return Err(Refused::Range);
    }
    Err(Refused::System("fork", NOT_SUPPORTED))
}

/// Nothing is folded: the heap is off.
#[must_use]
pub fn fold() -> Option<Fold> {
    None
}

/// The counts of a heap that is off.
#[must_use]
pub fn stats() -> Stats {
    Stats::default()
}

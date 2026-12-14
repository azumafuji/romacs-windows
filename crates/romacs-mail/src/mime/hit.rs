//! Why a message matched: the line of its body that holds a query's
//! words, clipped around the first, with each word's place in it.
//! Words match as FTS5's `unicode61 remove_diacritics 2` tokens do (case
//! and common accents folded, whole words, a trailing `*` a prefix), or,
//! for a filter typed live, anywhere in a word.

use crate::mime::snippet::SNIPPET_CHARS;
use serde::Serialize;

/// How a word is looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Whole words, as full-text search matched them.
    Words,
    /// Anywhere, as a filter matches what is typed so far.
    Substring,
}

/// One word to find, folded.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Needle {
    word: Vec<char>,
    prefix: bool,
}

/// What to look for: words from query terms (`Expr::text_terms`) or
/// filter words.
#[derive(Debug, Clone)]
pub struct Needles {
    words: Vec<Needle>,
    /// Terms of several words (a quoted phrase, `follow-up`): their words
    /// in order, nothing but punctuation and spaces between.
    phrases: Vec<Vec<Needle>>,
    mode: Mode,
}

impl Needles {
    /// The words of `terms`; in `Mode::Words` a term splits into its
    /// tokens (`bug#123` is `bug` and `123`), a trailing `*` a prefix.
    #[must_use]
    pub fn new<S: AsRef<str>>(terms: &[S], mode: Mode) -> Self {
        let mut needles = Vec::new();
        let mut phrases = Vec::new();
        for term in terms {
            let term = term.as_ref();
            match mode {
                Mode::Substring => {
                    let word = fold(term.trim());
                    if !word.is_empty() {
                        needles.push(Needle { word, prefix: true });
                    }
                }
                Mode::Words => {
                    let prefix = term.ends_with('*');
                    let tokens: Vec<&str> = term.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
                    let last = tokens.len().saturating_sub(1);
                    let words: Vec<Needle> = tokens
                        .into_iter()
                        .enumerate()
                        .map(|(i, token)| Needle { word: fold(token), prefix: prefix && i == last })
                        .collect();
                    if words.len() > 1 {
                        phrases.push(words.clone());
                    }
                    needles.extend(words);
                }
            }
        }
        Self { words: needles, phrases, mode }
    }

    /// Whether there is nothing to look for.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Where each word lies in `line`, as (start, end) character
    /// offsets, sorted, overlaps merged.
    #[must_use]
    pub fn spans(&self, line: &str) -> Vec<(usize, usize)> {
        let hay = fold(line);
        let mut spans = Vec::new();
        for needle in &self.words {
            let n = needle.word.len();
            if n == 0 || n > hay.len() {
                continue;
            }
            for at in 0..=hay.len() - n {
                if hay[at..at + n] == needle.word[..] && self.bounded(&hay, at, n, needle.prefix) {
                    spans.push((at, at + n));
                }
            }
        }
        for phrase in &self.phrases {
            spans.extend((0..hay.len()).filter_map(|at| self.phrase_at(&hay, at, phrase).map(|end| (at, end))));
        }
        spans.sort_unstable();
        spans.dedup_by(|b, a| {
            let merge = b.0 <= a.1;
            if merge {
                a.1 = a.1.max(b.1);
            }
            merge
        });
        spans
    }

    /// Where `phrase` starting at `at` in `hay` ends, if it is there.
    fn phrase_at(&self, hay: &[char], at: usize, phrase: &[Needle]) -> Option<usize> {
        let mut i = at;
        for (k, word) in phrase.iter().enumerate() {
            if k > 0 {
                let gap = i;
                while i < hay.len() && !hay[i].is_alphanumeric() {
                    i += 1;
                }
                if i == gap {
                    return None;
                }
            }
            let n = word.word.len();
            if i + n > hay.len() || hay[i..i + n] != word.word[..] || !self.bounded(hay, i, n, word.prefix) {
                return None;
            }
            i += n;
        }
        Some(i)
    }

    /// Whether `line` holds every phrase, its words in order.
    fn phrases_in(&self, line: &str) -> bool {
        let hay = fold(line);
        self.phrases.iter().all(|phrase| (0..hay.len()).any(|at| self.phrase_at(&hay, at, phrase).is_some()))
    }

    fn bounded(&self, hay: &[char], at: usize, n: usize, prefix: bool) -> bool {
        if self.mode == Mode::Substring {
            return true;
        }
        let before = at == 0 || !hay[at - 1].is_alphanumeric();
        let after = prefix || hay.get(at + n).is_none_or(|c| !c.is_alphanumeric());
        before && after
    }

    /// Whether `text` holds every word.
    #[must_use]
    pub fn all_in(&self, text: &str) -> bool {
        self.all_in_folded(&fold(text))
    }

    /// Whether `hay`, text already `fold`ed, holds every word.
    #[must_use]
    pub fn all_in_folded(&self, hay: &[char]) -> bool {
        self.words.iter().all(|needle| {
            let n = needle.word.len();
            n <= hay.len() && (0..=hay.len() - n).any(|at| hay[at..at + n] == needle.word[..] && self.bounded(hay, at, n, needle.prefix))
        })
    }
}

/// A line that shows a match, and where in it the words are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hit {
    /// The line, whitespace collapsed, clipped around its first word.
    pub snippet: String,
    /// (start, end) character offsets of the words in `snippet`.
    pub spans: Vec<(usize, usize)>,
}

/// The first line of `body` with one of `needles`: one its author wrote,
/// else a quoted one, a line holding every phrase before either.  None
/// when no line has one, or nothing is sought.
#[must_use]
pub fn find(body: &str, needles: &Needles) -> Option<Hit> {
    if needles.is_empty() {
        return None;
    }
    let lines = || body.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty());
    let first = |own: bool, whole: bool| {
        lines().filter(|l| quoted(l) != own && (!whole || needles.phrases_in(l))).find_map(|l| {
            let spans = needles.spans(&l);
            (!spans.is_empty()).then(|| clip(&l, &spans))
        })
    };
    first(true, true).or_else(|| first(false, true)).or_else(|| first(true, false)).or_else(|| first(false, false))
}

/// Whether `line` quotes another message.
#[must_use]
pub fn quoted(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('>') || line.starts_with('|')
}

/// `line` cut to `SNIPPET_CHARS` around its first span, `…` where cut.
fn clip(line: &str, spans: &[(usize, usize)]) -> Hit {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= SNIPPET_CHARS {
        return Hit { snippet: line.to_owned(), spans: spans.to_vec() };
    }
    let lead = SNIPPET_CHARS / 4;
    let mut start = spans[0].0.saturating_sub(lead).min(chars.len() - SNIPPET_CHARS);
    // Start at a word.
    while start > 0 && start < spans[0].0 && !chars[start - 1].is_whitespace() {
        start += 1;
    }
    let end = (start + SNIPPET_CHARS).min(chars.len());
    let pre = usize::from(start > 0);
    let mut snippet: String = if start > 0 { "…".into() } else { String::new() };
    snippet.extend(&chars[start..end]);
    if end < chars.len() {
        snippet.push('…');
    }
    let spans = spans
        .iter()
        .filter(|(s, e)| *s >= start && *e <= end)
        .map(|(s, e)| (s - start + pre, e - start + pre))
        .collect();
    Hit { snippet, spans }
}

/// `text` with case and common Latin accents folded, one char per char,
/// so offsets into it are offsets into `text`.
#[must_use]
pub fn fold(text: &str) -> Vec<char> {
    text.chars().map(fold_char).collect()
}

fn fold_char(c: char) -> char {
    let c = c.to_lowercase().next().unwrap_or(c);
    if c.is_ascii() {
        return c;
    }
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ğ' => 'g',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ı' => 'i',
        'ł' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ř' => 'r',
        'ś' | 'š' | 'ş' => 's',
        'ť' | 'ţ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_and_prefixes_fold_case_and_accents() {
        let words = Needles::new(&["emacs", "caf*"], Mode::Words);
        assert_eq!(words.spans("Emacs and xemacs at the Café"), [(0, 5), (24, 27)]);
        let bug = Needles::new(&["bug#123"], Mode::Words);
        assert_eq!(bug.spans("see bug 123 and bug#1234"), [(4, 11), (16, 19)]);
    }

    #[test]
    fn substrings_match_inside_words() {
        let typed = Needles::new(&["mac"], Mode::Substring);
        assert_eq!(typed.spans("Emacs"), [(1, 4)]);
        assert!(typed.all_in("xemacs"));
        assert!(!Needles::new(&["mac", "vim"], Mode::Substring).all_in("emacs"));
    }

    #[test]
    fn own_lines_come_before_quotes() {
        let needles = Needles::new(&["dash"], Mode::Words);
        let body = "Ann wrote:\n> use dash here\n\nI   would not use dash.\n";
        let hit = find(body, &needles).unwrap();
        assert_eq!(hit.snippet, "I would not use dash.");
        assert_eq!(hit.spans, [(16, 20)]);
        assert_eq!(find("> only dash quoted", &needles).unwrap().snippet, "> only dash quoted");
        assert_eq!(find("nothing here", &needles), None);
    }

    #[test]
    fn a_phrase_prefers_the_line_with_its_words_in_order() {
        let needles = Needles::new(&["release date"], Mode::Words);
        let body = "The release is near.\nWe set the release date today.\n";
        let hit = find(body, &needles).unwrap();
        assert_eq!(hit.snippet, "We set the release date today.");
        assert_eq!(hit.spans, [(11, 23)], "the phrase marked whole");
        assert_eq!(find("Release notes only.", &needles).unwrap().snippet, "Release notes only.", "words alone, failing that");
        let hyphen = Needles::new(&["follow-up"], Mode::Words);
        assert_eq!(find("Follow the thread.\nA follow-up came.", &hyphen).unwrap().snippet, "A follow-up came.");
    }

    #[test]
    fn long_lines_clip_around_the_hit() {
        let line = format!("{} needle {}", "word ".repeat(60), "tail ".repeat(60));
        let hit = find(&line, &Needles::new(&["needle"], Mode::Words)).unwrap();
        assert!(hit.snippet.starts_with('…') && hit.snippet.ends_with('…'));
        let (s, e) = hit.spans[0];
        let chars: Vec<char> = hit.snippet.chars().collect();
        assert_eq!(chars[s..e].iter().collect::<String>(), "needle");
        assert!(chars.len() <= SNIPPET_CHARS + 2);
    }
}

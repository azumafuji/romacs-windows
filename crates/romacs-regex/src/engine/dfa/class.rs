//! Character classes: characters partitioned by the vector of the NFA's
//! per-character test results, so the DFA caches one transition per class.
//!
//! GNU has no counterpart.

use crate::engine::dfa::nfa::{Assertions, Nfa, Predicate};
use crate::engine::matcher::step::{Subject, re_text_char};
use crate::engine::pattern::CompiledPattern;
use crate::engine::syntax::DefaultSyntaxLookup;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

/// Facts about one character that the zero-width anchors read, besides
/// the predicates.  Only the facts a pattern's anchors read are kept
/// ([`Nfa::fact_mask`]), so they split no class needlessly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Facts(pub(crate) u8);

impl Facts {
    /// No character: the position is the start of the text (only ever a
    /// PREVIOUS-character fact).
    pub const EDGE: Self = Self(1 << 0);
    /// The character is a newline (`^` after it, `$` before it).
    pub const NEWLINE: Self = Self(1 << 1);

    pub const fn empty() -> Self {
        Self(0)
    }

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// The facts of a character whose first byte is `first_byte`.
    #[inline]
    pub(crate) const fn of_first_byte(first_byte: u8, mask: Self) -> Self {
        if first_byte == b'\n' {
            Self(Self::NEWLINE.0 & mask.0)
        } else {
            Self(0)
        }
    }
}

impl std::ops::BitOr for Facts {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl Nfa {
    /// The character facts this pattern's assertions read.
    pub fn fact_mask(&self) -> Facts {
        let mut mask = Facts::empty();
        if self
            .assertions
            .intersects(Assertions::BEG_LINE | Assertions::END_LINE)
        {
            mask = mask | Facts::NEWLINE;
        }
        mask
    }
}

/// The class of a character: the set of predicates that accept it, and its
/// facts.  Two characters with the same key are indistinguishable to the
/// pattern, so the DFA steps them with one transition.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ClassKey {
    accepts: SmallVec<[u64; 2]>,
    pub facts: Facts,
}

impl ClassKey {
    #[inline]
    pub fn accepts(&self, predicate: u16) -> bool {
        let predicate = predicate as usize;
        self.accepts[predicate / 64] & (1 << (predicate % 64)) != 0
    }
}

impl Nfa {
    /// Whether `predicate` accepts the character at `d` (`len` bytes): the
    /// matcher's own per-character test.
    fn predicate_accepts(
        &self,
        predicate: Predicate,
        subject: &Subject<'_>,
        d: usize,
        len: usize,
    ) -> bool {
        let accepted = match predicate {
            Predicate::Literal { pc, lit_off } => {
                let pc = pc as usize;
                let count = self.bytecode[pc + 1] as usize;
                let literal = &self.bytecode[pc + 2..pc + 2 + count];
                subject
                    .literal_char(literal, usize::from(lit_off), d)
                    .map(|(_, n)| n)
            }
            Predicate::AnyChar => subject.any_char(d),
            Predicate::Charset { pc } => subject.charset(pc as usize, d),
        };
        debug_assert!(accepted.is_none_or(|advance| advance == len));
        accepted.is_some()
    }

    /// The class of the character at `d` of `text`, `len` bytes long.
    pub fn class_key_at(
        &self,
        pattern: &CompiledPattern,
        text: &[u8],
        d: usize,
        len: usize,
        mask: Facts,
    ) -> ClassKey {
        // Eligible patterns consume characters without table or point reads.
        let subject = Subject {
            pattern,
            text,
            stop: d + len,
            syntax: &DefaultSyntaxLookup,
            point: 0,
        };
        let mut accepts: SmallVec<[u64; 2]> =
            SmallVec::from_elem(0, self.predicates.len().div_ceil(64).max(1));
        for (i, &predicate) in self.predicates.iter().enumerate() {
            if self.predicate_accepts(predicate, &subject, d, len) {
                accepts[i / 64] |= 1 << (i % 64);
            }
        }
        ClassKey {
            accepts,
            facts: Facts::of_first_byte(text[d], mask),
        }
    }
}

/// `byte_class` value of a byte whose class is not known yet (or, for the
/// bytes of a non-ASCII character of multibyte text, is never kept there).
pub const UNKNOWN_CLASS: u8 = 0xFF;
/// Class ids are `u8` below [`UNKNOWN_CLASS`].
pub const MAX_CLASSES: usize = UNKNOWN_CLASS as usize;
const WIDE_SLOTS: usize = 512;
const WIDE_EMPTY: u32 = u32::MAX;

/// What the character-to-class maps of one pattern are valid for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassContext {
    /// [`crate::CaseTable::write_tick`] when a case table's non-ASCII
    /// translations are read, else 0.
    pub case_tick: u64,
    target_multibyte: bool,
}

impl ClassContext {
    /// The context of a search of `pattern`.
    pub fn of_search(pattern: &CompiledPattern) -> Self {
        let case_table = pattern
            .translate
            .as_ref()
            .and_then(|translate| translate.table.as_ref());
        Self {
            case_tick: case_table.map_or(0, |table| table.write_tick()),
            target_multibyte: pattern.target_multibyte(),
        }
    }
}

/// Too many distinct classes for `u8` ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooManyClasses;

/// The classes of one pattern and the character-to-class maps.
///
/// Class ids name [`ClassKey`]s, which do not depend on the search context,
/// so a context change (a case-table write, another representation) only
/// empties the maps from characters to ids; the DFA's transitions, keyed by
/// class id, stay valid.
pub struct CharClasses {
    /// Class of each byte: every byte of unibyte text, ASCII of multibyte.
    pub byte_class: [u8; 256],
    /// Direct-mapped `(character code, class)` memo for the other characters.
    wide: Box<[(u32, u8)]>,
    keys: Vec<ClassKey>,
    ids: FxHashMap<ClassKey, u8>,
    context: Option<ClassContext>,
    mask: Facts,
    /// Context changes that emptied the maps.
    pub resets: u64,
}

impl CharClasses {
    pub fn new(mask: Facts) -> Self {
        Self {
            byte_class: [UNKNOWN_CLASS; 256],
            wide: vec![(WIDE_EMPTY, 0); WIDE_SLOTS].into_boxed_slice(),
            keys: Vec::new(),
            ids: FxHashMap::default(),
            context: None,
            mask,
            resets: 0,
        }
    }

    /// Make the maps valid for a search in `context`.
    pub fn sync(&mut self, context: ClassContext) {
        if self.context == Some(context) {
            return;
        }
        if self.context.is_some() {
            self.resets += 1;
        }
        self.byte_class = [UNKNOWN_CLASS; 256];
        self.wide.fill((WIDE_EMPTY, 0));
        self.context = Some(context);
    }

    #[inline]
    pub fn key(&self, class: u8) -> &ClassKey {
        &self.keys[class as usize]
    }

    #[inline]
    pub fn facts(&self, class: u8) -> Facts {
        self.keys[class as usize].facts
    }

    /// Columns required by the transition table.
    pub(super) fn class_count(&self) -> usize {
        self.keys.len()
    }

    fn intern(&mut self, key: ClassKey) -> Result<u8, TooManyClasses> {
        if let Some(&id) = self.ids.get(&key) {
            return Ok(id);
        }
        if self.keys.len() >= MAX_CLASSES {
            return Err(TooManyClasses);
        }
        let id = u8::try_from(self.keys.len()).map_err(|_| TooManyClasses)?;
        self.keys.push(key.clone());
        self.ids.insert(key, id);
        Ok(id)
    }

    /// The class and byte length of the character at `d` (`d < text.len()`),
    /// from the maps or computed now.
    pub fn class_at(
        &mut self,
        nfa: &Nfa,
        pattern: &CompiledPattern,
        text: &[u8],
        d: usize,
    ) -> Result<(u8, usize), TooManyClasses> {
        let byte = text[d];
        let tabled = !pattern.target_multibyte() || byte < 0x80;
        if tabled {
            let class = self.byte_class[byte as usize];
            if class != UNKNOWN_CLASS {
                return Ok((class, 1));
            }
        }
        let (code, len) = re_text_char(text, d, pattern.target_multibyte())
            .expect("a class is asked for a character inside the text");
        if !tabled {
            let slot = self.wide[code as usize % WIDE_SLOTS];
            if slot.0 == code {
                return Ok((slot.1, len));
            }
        }
        let key = nfa.class_key_at(pattern, text, d, len, self.mask);
        let class = self.intern(key)?;
        if tabled {
            self.byte_class[byte as usize] = class;
        } else {
            self.wide[code as usize % WIDE_SLOTS] = (code, class);
        }
        Ok((class, len))
    }
}

//! Core VM representation types: forms, tagged values, hash state, variable
//! redirects, and cohesive non-root VM state clusters.
use crate::{Vm, brand, forwarded, handle};

/// A machine word as a 32-bit field, including sign-extended values.
/// Use only for formats that discard the upper bits.
#[expect(clippy::cast_possible_truncation, reason = "the field stores exactly the low word")]
pub(crate) fn low_word(word: u64) -> u32 {
    word as u32
}

pub(crate) type NameMap<K, V> = std::collections::HashMap<K, V, NameState>;
pub(crate) type NameSet<K> = std::collections::HashSet<K, NameState>;

/// foldhash seeded by values the map itself holds: its own random seed and a
/// shared one this process leaked to the heap. A map in a world image
/// (`world::arena`) then hashes alike in every process that maps it, where
/// foldhash's own `RandomState` reads a seed each process draws anew.
/// Its own seed and the shared one are kept beside the state made of them,
/// so a copy (`Schema::copy`) hashes as its source does; the state, made
/// once, is what every hash starts from.
#[derive(Clone)]
pub(crate) struct NameState {
    state: foldhash::fast::SeedableRandomState,
    seed: u64,
    shared: &'static foldhash::SharedSeed,
}
// SAFETY: its own seed is a number, and its shared seed the one `default`
// leaked to the heap, never foldhash's global one in a writable static.
unsafe impl romacs_snapshot::SnapshotSafe for NameState {}
impl romacs_snapshot::Schema for NameState {
    const LEAF: bool = true;
    fn walk(&self, _: &mut romacs_snapshot::Walk<'_>) {}
    fn any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut romacs_snapshot::Settle) {}
    /// The shared seed leaked again, once for every state that shares it:
    /// a copy holds no reference into its source's heap.
    fn copy(&self, c: &mut romacs_snapshot::Copier) -> Self {
        let address = std::ptr::from_ref(self.shared) as usize;
        let shared = c.leaked(address, |_| Box::leak(Box::new(self.shared.clone())));
        Self { state: foldhash::fast::SeedableRandomState::with_seed(self.seed, shared), seed: self.seed, shared }
    }
}

impl Default for NameState {
    fn default() -> Self {
        use std::hash::BuildHasher;
        static SHARED: std::sync::OnceLock<&'static foldhash::SharedSeed> = std::sync::OnceLock::new();
        let random = || std::collections::hash_map::RandomState::new().hash_one(0u8);
        let shared = *SHARED.get_or_init(|| Box::leak(Box::new(foldhash::SharedSeed::from_u64(random()))));
        let seed = random();
        NameState { state: foldhash::fast::SeedableRandomState::with_seed(seed, shared), seed, shared }
    }
}

impl std::hash::BuildHasher for NameState {
    type Hasher = foldhash::fast::FoldHasher<'static>;
    fn build_hasher(&self) -> Self::Hasher {
        self.state.build_hasher()
    }
}

pub type Result<T> = std::result::Result<T, String>;

/// Opaque compiler identity. Source APIs cannot construct one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, romacs_snapshot::Snapshot)]
pub struct GeneratedName(pub(crate) u64);
impl std::fmt::Display for GeneratedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, romacs_snapshot::Snapshot)]
pub enum Form {
    Int(i64),
    Float(f64),
    Sym(String),
    /// Compiler-only identity; neither the reader nor JSON transport produces it.
    #[doc(hidden)]
    Generated(GeneratedName),
    List(Vec<Form>),
    String(String),
    Bytes(Vec<u8>),
    Vector(Vec<Form>),
    Dotted(Vec<Form>, Box<Form>),
    /// Compiler-only: a heap object with no source spelling (a closure, a
    /// buffer, ...) carried by a macro expansion or an `eval` datum, exactly
    /// as GNU's evaluator carries it (src/eval.c eval_sub). Produced only by
    /// `Vm::expansion_form`; the object is rooted while the form lives
    /// (`FormObject`), and it must not outlive the compilation that
    /// consumes it, which moves it into a traced `Op::Const`.
    #[doc(hidden)]
    Object(handle::FormObject),
}
// SAFETY: a form's objects are rooted handles (`FormObject`), never raw Values.
unsafe impl crate::brand::Plain for Form {}
/// A clone grows the native stack as the form nests (`eval_depth::grown`):
/// the compiler's rewrites clone whole operands (`expand.rs`), which overflowed
/// a stack when a deep `and` or `or` chain was compiled. Leaves clone in place.
impl Clone for Form {
    fn clone(&self) -> Self {
        match self {
            Self::Int(n) => Self::Int(*n),
            Self::Float(n) => Self::Float(*n),
            Self::Sym(name) => Self::Sym(name.clone()),
            Self::Generated(id) => Self::Generated(*id),
            Self::String(text) => Self::String(text.clone()),
            Self::Bytes(bytes) => Self::Bytes(bytes.clone()),
            Self::Object(object) => Self::Object(object.clone()),
            Self::List(items) => crate::eval_depth::grown(|| Self::List(items.clone())),
            Self::Vector(items) => crate::eval_depth::grown(|| Self::Vector(items.clone())),
            Self::Dotted(items, tail) => crate::eval_depth::grown(|| Self::Dotted(items.clone(), tail.clone())),
        }
    }
}
impl Form {
    /// Whether the form holds no other: not a list, a vector or a dotted list.
    pub(crate) fn is_leaf(&self) -> bool {
        !matches!(self, Self::List(_) | Self::Vector(_) | Self::Dotted(..))
    }
    /// Drop the form by a loop over its subforms, where `drop` recurses once a
    /// level: for a form the compiler made, which can nest deeper than any
    /// stack (`Vm::expr_owned`). Leaves drop at once, so the loop holds only
    /// the subforms that hold others.
    pub(crate) fn discard(self) {
        let mut pending = vec![self];
        while let Some(form) = pending.pop() {
            match form {
                Self::List(items) | Self::Vector(items) => pending.extend(items.into_iter().filter(|f| !f.is_leaf())),
                Self::Dotted(items, tail) => {
                    pending.extend(items.into_iter().filter(|f| !f.is_leaf()));
                    pending.push(*tail);
                }
                _ => {}
            }
        }
    }
}
impl Form {
    /// Decode an already-read Lisp form. JSON strings name symbols and arrays
    /// represent lists. String and vector literals use one-key objects such
    /// as `{"string":"text"}` and `{"vector":[1,2]}`.
    ///
    /// # Errors
    ///
    /// Returns an error if a number fits neither `i64` nor `f64`, or if any
    /// value, including a list or vector member, has an unsupported shape.
    pub fn from_json(v: serde_json::Value) -> Result<Self> {
        match v {
            serde_json::Value::Number(n) => n
                .as_i64()
                .map(Self::Int)
                .or_else(|| n.as_f64().map(Self::Float))
                .ok_or_else(|| "number required".into()),
            serde_json::Value::String(s) => Ok(Self::Sym(s)),
            serde_json::Value::Array(a) => Ok(Self::List(
                a.into_iter().map(Self::from_json).collect::<Result<_>>()?,
            )),
            serde_json::Value::Object(mut o) if o.len() == 1 && o.contains_key("string") => {
                let Some(val) = o.remove("string") else {
                    return Err("string literal required".into());
                };
                Ok(Self::String(
                    val.as_str()
                        .ok_or("string literal required")?
                        .to_owned(),
                ))
            }
            serde_json::Value::Object(mut o) if o.len() == 1 && o.contains_key("vector") => {
                let Some(a) = o.remove("vector") else {
                    return Err("vector literal required".into());
                };
                Ok(Self::Vector(
                    a.as_array()
                        .ok_or("vector literal required")?
                        .iter()
                        .cloned()
                        .map(Self::from_json)
                        .collect::<Result<_>>()?,
                ))
            }
            _ => Err("invalid already-read form transport".into()),
        }
    }
    pub(crate) fn name(&self) -> Result<crate::Name> {
        match self {
            Self::Sym(s) => Ok(crate::Name::Source(s.clone())),
            Self::Generated(id) => Ok(crate::Name::Generated(*id)),
            _ => Err("symbol required".into()),
        }
    }
    pub(crate) fn sym(&self) -> Result<&str> {
        if let Self::Sym(s) = self {
            Ok(s)
        } else {
            Err("symbol required".into())
        }
    }
    pub(crate) fn list(&self) -> Result<&[Form]> {
        if let Self::List(a) = self {
            Ok(a)
        } else if matches!(self, Self::Sym(s) if s == "nil") {
            Ok(&[])
        } else {
            Err("list required".into())
        }
    }
}

/// The symbol NAME as a form.
pub(crate) fn sym(name: &str) -> Form { Form::Sym(name.into()) }
pub(crate) fn nil() -> Form { sym("nil") }
/// The call of HEAD on ARGS.
pub(crate) fn call(head: &str, args: Vec<Form>) -> Form { Form::List(std::iter::once(sym(head)).chain(args).collect()) }
pub(crate) fn quote(form: Form) -> Form { call("quote", vec![form]) }
pub(crate) fn progn(forms: Vec<Form>) -> Form { call("progn", forms) }
/// Whether FORM reads as nil: the symbol or the empty list.
pub(crate) fn is_nil(form: &Form) -> bool { matches!(form, Form::Sym(s) if s == "nil") || matches!(form, Form::List(v) if v.is_empty()) }

/// Two-bit fixnums and three-bit reference tags; private indices move at collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct Value(pub(crate) u64);

/// A Value no collection frees or moves: nil, t, unbound, a fixnum, a
/// primitive, or a symbol that is not an obarray's (`reclaim_obarray_symbols`
/// frees those and reuses their slots). Plain data, so orchestration may carry
/// one across a collection point (`brand`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Imm(Value);
// SAFETY: `new` admits only values no collection frees or moves, and
// `literal` and `NIL` admit only fixnums, nil and t.
unsafe impl brand::Plain for Imm {}
impl Imm {
    pub(crate) const NIL: Self = Self(Value::NIL);

    /// An inline literal needs no VM lookup and holds no symbol or primitive.
    pub(crate) fn literal(value: Value) -> Option<Self> {
        (value.integer_value().is_some() || matches!(value, Value::NIL | Value::TRUE)).then_some(Self(value))
    }

    pub(crate) fn new(vm: &Vm, value: Value) -> Option<Self> {
        let fixed = match value.tag() {
            1 | 6 => true,
            7 => value.payload() == 0 || !vm.reclaimable(value.payload() - 1),
            _ => value == Value::NIL || value == Value::TRUE,
        };
        fixed.then_some(Imm(value))
    }
    pub(crate) fn get(self) -> Value {
        self.0
    }
}

impl Value {
    pub const NIL: Self = Self(0);
    pub const TRUE: Self = Self(2);
    /// t for true, nil for false.
    #[inline]
    pub const fn from_bool(b: bool) -> Self {
        if b { Self::TRUE } else { Self::NIL }
    }
    pub(crate) const UNBOUND: Self = Self(7);
    pub const MAX_FIXNUM: i64 = (1i64 << 61) - 1;
    pub const MIN_FIXNUM: i64 = -(1i64 << 61);
    // Logical tags retain their arena numbers. Physical 101 belongs to fixnums;
    // cells use 010 with a one-based payload, leaving bare 010 for t.
    #[inline]
    pub(crate) fn tag(self) -> u64 {
        if self.0 & 3 == 1 {
            1
        } else if self.0 & 7 == 2 && self != Self::TRUE {
            5
        } else {
            self.0 & 7
        }
    }
    /// The table index encoded by a reference. Cell indices are stored one-based.
    #[inline]
    pub(crate) fn payload(self) -> usize {
        let index = (self.0 >> 3) - u64::from(self.tag_is(5));
        usize::try_from(index).expect("a reference was encoded from a native index")
    }
    /// Encode a signed number or native count without wrapping into a negative fixnum.
    pub fn integer(n: impl TryInto<i64>) -> Result<Self> {
        Self::fixnum(n).ok_or_else(|| "fixnum overflow".into())
    }
    /// The fixnum N, allocation-free for threaded handlers: a Result's error
    /// String, or an out-of-line call returning through a stack slot, stops
    /// LLVM from tail-dispatching to the next handler, so loops would grow
    /// the native stack.
    #[inline]
    pub fn fixnum(n: impl TryInto<i64>) -> Option<Self> {
        let n = n.try_into().ok()?;
        (Self::MIN_FIXNUM..=Self::MAX_FIXNUM).contains(&n).then_some(Self((n.cast_unsigned() << 2) | 1))
    }
    /// Encode a VM-owned count, code or register already known to fit.
    /// Use `integer` or `fixnum` when the caller can supply a larger number.
    #[inline]
    pub(crate) fn expect_fixnum(n: impl TryInto<i64>) -> Self {
        Self::fixnum(n).expect("internal value fits a fixnum")
    }
    #[inline]
    pub(crate) fn integer_value(self) -> Option<i64> {
        self.tag_is(1).then_some(self.0.cast_signed() >> 2)
    }
    #[inline]
    pub(crate) fn index_value(self) -> Option<usize> {
        self.integer_value()?.try_into().ok()
    }
    /// Recover a nonnegative index saved in a continuation register.
    pub(crate) fn saved_index(self) -> usize {
        self.index_value().expect("saved index is a nonnegative fixnum")
    }
    pub fn as_integer(self) -> Result<i64> {
        self.integer_value()
            .ok_or_else(|| "integer required".into())
    }
    pub(crate) const fn reference(index: usize, tag: u64) -> Self {
        if tag == 5 {
            Self((((index as u64) + 1) << 3) | 2)
        } else {
            Self(((index as u64) << 3) | tag)
        }
    }
    /// The index of a reference with logical tag TAG. Check the tag before
    /// decoding so a fixnum or a symbol is never used as an unrelated index.
    #[inline]
    pub(crate) fn index_if(self, tag: u64) -> Option<usize> {
        self.tag_is(tag).then(|| self.payload())
    }
    #[inline]
    pub(crate) fn index(self, tag: u64) -> Result<usize> {
        self.index_if(tag).ok_or_else(|| wrong_tag(tag))
    }
    /// Whether this value has logical tag TAG; every caller passes a
    /// constant. A tag that is its own three bits is one mask and compare,
    /// as in `index_if`. `tag() == TAG` also pays the fixnum test, which
    /// LLVM does not fold away: a cons test is 8 instructions against 3.
    #[inline]
    pub(crate) fn tag_is(self, tag: u64) -> bool {
        match tag {
            0 | 3 | 4 | 6 | 7 => self.0 & 7 == tag,
            1 => self.0 & 3 == 1,
            5 => self.0 & 7 == 2 && self != Self::TRUE,
            _ => self.tag() == tag,
        }
    }
    /// The object table entry this object reference names: its index less
    /// one. Nil shares the tag with index 0 and names no object; taking its
    /// entry is the caller's bug, which a debug build stops at and a release
    /// build signals. Neither wraps to a wrong entry.
    pub(crate) fn object_index(self) -> Result<usize> {
        let index = self.index(0)?;
        debug_assert!(index != 0, "object_index: nil names no object table entry");
        index.checked_sub(1).ok_or_else(|| "nil names no object".into())
    }
    /// As `object_index`, None for nil and every other non-object, where
    /// the caller means "no object" by them.
    #[inline]
    pub(crate) fn object_index_if(self) -> Option<usize> {
        self.index_if(0)?.checked_sub(1)
    }
}

/// `Value::index`'s refusal, built only when it is one. Callers that test
/// with `index` meet it on ordinary control flow, so its text is copied from
/// a constant rather than formatted.
#[cold]
#[inline(never)]
fn wrong_tag(tag: u64) -> String {
    const TEXT: [&str; 8] = [
        "wrong value type (expected tag 0)", "wrong value type (expected tag 1)",
        "wrong value type (expected tag 2)", "wrong value type (expected tag 3)",
        "wrong value type (expected tag 4)", "wrong value type (expected tag 5)",
        "wrong value type (expected tag 6)", "wrong value type (expected tag 7)",
    ];
    usize::try_from(tag).ok().and_then(|i| TEXT.get(i)).map_or_else(|| format!("wrong value type (expected tag {tag})"), |&text| text.into())
}

/// A variable's declaration as one with buffer-local values: written at
/// its first localization (GNU's `SYMBOL_LOCALIZED` and `local_if_set`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum Localness {
    /// Never localized: no buffer has a local value of it.
    Never,
    /// `make-local-variable`: a buffer has a local once made there.
    Explicit,
    /// `make-variable-buffer-local`: setting it makes the buffer's local.
    Automatic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum VariableRedirect {
    /// A slot value whose assignment still needs the general checks.
    Plain,
    /// A plain variable that may be assigned directly to its slot.
    PlainWritable,
    /// GNU `SYMBOL_LOCALIZED`: buffers may hold local values of it, each in
    /// its own store. Set-only: never cleared once published.
    Localized,
    /// A built-in's native default, with per-buffer values as `Localized`'s,
    /// held as the native storage holds them (`Vm::localized_value`).
    LocalizedForwarded(forwarded::Fwd),
    /// GNU `SYMBOL_VARALIAS` (lisp.h): this variable IS another one. Holds a
    /// stable slot ID, never a moving heap Value, so it needs no tracing.
    Alias(usize),
    /// GNU `SYMBOL_FORWARDED` (lisp.h): a built-in variable whose value lives
    /// in runtime storage (`forwarded.rs`), never in the symbol's value cell.
    Forwarded(forwarded::Fwd),
}

/// What a binding stack entry restores or releases on unwind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum Let {
    /// `SPECPDL_LET`: a variable with no per-buffer values.
    Plain,
    /// `SPECPDL_LET_DEFAULT`: the default of a localized variable.
    Default,
    /// `SPECPDL_LET_LOCAL`: the owner buffer's local.
    Local,
    /// A primitive's cleanup, kept with the turn across a wait.
    Hold(Hold),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum Hold { Position, Excursion, Buffer, Cursor, Output, Reset }

const _: () = assert!(size_of::<Let>() == 1);

/// A symbol's declaration as the compiler sees it (`Vm::special_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, romacs_snapshot::Snapshot)]
pub(crate) enum SpecialKind {
    Lexical = 0,
    FileLocal = 1,
    Global = 2,
}

/// `Vm::call_flags` bit: profiler, debug-on-next-call, or debug-on-exit is active.
pub(crate) const CALL_PROFILER: u8 = 1 << 0;
/// `Vm::call_flags` bit: startup call observation is active (`Backtrace::observe`).
pub(crate) const CALL_OBSERVING: u8 = 1 << 1;

/// Test-only hit counters and toggles folded into one `Vm` field.
#[cfg(test)]
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct TestStats {
    // CELL(Plain)
    pub(crate) variable_read_probes: std::cell::Cell<usize>,
    pub(crate) speculative_hits: usize,
    pub(crate) inline_hits: usize,
    /// Calls a direct site made of a general closure it remembered (`GENERAL_ENTRY`).
    pub(crate) general_hits: usize,
    /// Calls a site made of a generated primitive it remembered (`GENERATED_ENTRY`).
    pub(crate) generated_hits: usize,
    /// Member calls a continuation made of the closure it remembered (`KEntry`).
    pub(crate) k_entry_hits: usize,
    /// Calls that found their symbol's resolution remembered (`SymbolEntry`).
    pub(crate) symbol_entry_hits: usize,
    /// Applies a direct site made without the generic path.
    pub(crate) apply_hits: usize,
    pub(crate) disable_inline: bool,
    pub(crate) speculative_misses: usize,
    /// Times `buffer_index` resolved the current buffer afresh.
    pub(crate) buffer_resolutions: usize,
}

#[cfg(test)]
mod object_index_tests {
    use super::*;
    /// An object reference's entry is its index less one; nil names none.
    #[test]
    fn an_object_reference_names_its_entry_and_nil_none() {
        assert_eq!(Value::reference(5, 0).object_index(), Ok(4));
        assert_eq!(Value::reference(5, 0).object_index_if(), Some(4));
        assert_eq!(Value::NIL.object_index_if(), None);
    }
    /// Taking nil's entry is the caller's bug: a debug build stops there.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "nil names no object table entry")]
    fn a_debug_build_stops_at_nils_entry() {
        let _ = Value::NIL.object_index();
    }
    /// A release build signals it, and never wraps to an entry.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_signals_for_nils_entry() {
        assert!(Value::NIL.object_index().is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::Value;

    #[test]
    fn low_word_retains_sign_extended_and_wrapped_fields() {
        assert_eq!(super::low_word(u64::MAX), u32::MAX);
        assert_eq!(super::low_word(0x0000_0001_0000_0000), 0);
        assert_eq!(super::low_word(0xffff_ffff_e0e0_4123), 0xe0e0_4123);
    }

    #[test]
    fn integer_accepts_counts_and_rejects_overflow_before_sign_conversion() {
        for n in [Value::MIN_FIXNUM, -1, 0, Value::MAX_FIXNUM] {
            assert_eq!(Value::integer(n).unwrap().integer_value(), Some(n));
        }
        assert_eq!(Value::integer(123_usize), Value::integer(123_i64));
        for n in [Value::MIN_FIXNUM - 1, Value::MAX_FIXNUM + 1] {
            assert!(Value::integer(n).is_err());
        }
        assert!(Value::integer(u64::MAX).is_err());
        #[cfg(target_pointer_width = "64")]
        assert!(Value::integer(usize::MAX).is_err());
    }

    #[test]
    fn reference_indices_respect_logical_tags_and_one_based_cells() {
        for tag in [0, 3, 4, 5, 6, 7] {
            for index in [0, 1, 23, 65_535] {
                let v = Value::reference(index, tag);
                assert_eq!(v.payload(), index);
                for expected in 0..=7 {
                    assert_eq!(v.index_if(expected), (tag == expected).then_some(index));
                }
            }
        }
        assert_eq!(Value::TRUE.index_if(5), None);
        assert_eq!(Value::expect_fixnum(-1).index_if(5), None);
    }

    #[test]
    fn only_nonnegative_fixnums_are_indices() {
        for value in [Value::NIL, Value::TRUE, Value::expect_fixnum(-1)] {
            assert_eq!(value.index_value(), None);
        }
        for index in [0_usize, 1, 123, 65_535] {
            let value = Value::expect_fixnum(index);
            assert_eq!(value.index_value(), Some(index));
            assert_eq!(value.saved_index(), index);
        }
    }
}

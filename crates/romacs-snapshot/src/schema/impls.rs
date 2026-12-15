//! `Schema` for the standard library's and other crates' data types the
//! derived types hold: what each owns and contains, for a walk. Byte counts are
//! exact for sequences, text and boxes; for hash tables, B-trees, ropes,
//! bignums and shared pointers they are estimates from their lengths and
//! capacities, without node overhead or padding.
use super::{EMPTY_HASH_TABLE, Schema, Settle, Walk};
use crate::copy::{Copier, Partial, Pointee};
use std::any::Any;
use std::mem::{size_of, size_of_val};

/// Values with nothing to visit and no allocation of their own.
macro_rules! leaves {
    ($($t:ty),* $(,)?) => {
        $(
            impl Schema for $t {
                const LEAF: bool = true;
                fn walk(&self, _: &mut Walk<'_>) {}
                fn any(&self) -> Option<&dyn Any> {
                    Some(self)
                }
                fn settle(&mut self, _: &mut Settle) {}
                fn copy(&self, _: &mut Copier) -> Self {
                    self.clone()
                }
            }
        )*
    };
}
leaves!(u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64, bool, char, (),
        std::time::Duration, std::time::SystemTime, std::num::NonZeroU32, std::num::NonZeroU64, std::num::NonZeroUsize,
        std::hash::RandomState, rustc_hash::FxBuildHasher, foldhash::fast::FixedState,
        romacs_store::Key, romacs_store::AnchorId, romacs_store::Bias);

/// Atomics: leaves, copied by their value now.
macro_rules! atomics {
    ($($t:ty),* $(,)?) => {
        $(
            impl Schema for $t {
                const LEAF: bool = true;
                fn walk(&self, _: &mut Walk<'_>) {}
                fn any(&self) -> Option<&dyn Any> {
                    Some(self)
                }
                fn settle(&mut self, _: &mut Settle) {}
                fn copy(&self, _: &mut Copier) -> Self {
                    <$t>::new(self.load(std::sync::atomic::Ordering::Relaxed))
                }
            }
        )*
    };
}
atomics!(std::sync::atomic::AtomicBool, std::sync::atomic::AtomicU8, std::sync::atomic::AtomicU32,
         std::sync::atomic::AtomicU64, std::sync::atomic::AtomicUsize, std::sync::atomic::AtomicI64);

/// Unsized text, met through a pointer that owns it.
macro_rules! unsized_text {
    ($($t:ty),* $(,)?) => {
        $(
            impl Schema for $t {
                const LEAF: bool = true;
                fn walk(&self, _: &mut Walk<'_>) {}
                fn any(&self) -> Option<&dyn Any> {
                    None
                }
                fn settle(&mut self, _: &mut Settle) {}
            }
        )*
    };
}
unsized_text!(str, std::path::Path, std::ffi::OsStr);

/// Owned text: an allocation of its capacity.
macro_rules! owned_text {
    ($($t:ty),* $(,)?) => {
        $(
            impl Schema for $t {
                fn walk(&self, w: &mut Walk<'_>) {
                    w.own(self.capacity());
                }
                fn any(&self) -> Option<&dyn Any> {
                    Some(self)
                }
                fn settle(&mut self, _: &mut Settle) {}
                fn copy(&self, _: &mut Copier) -> Self {
                    self.clone()
                }
                // A chunk of 64 bytes an element, as a rope's.
                fn weigh(&self, budget: &mut usize) {
                    *budget = budget.saturating_sub(size_of_val(&**self) / 64);
                }
            }
        )*
    };
}
owned_text!(std::path::PathBuf, std::ffi::OsString);

/// The bytes of text a step of a copy takes at most (`String::copy_step`).
const TEXT_CHUNK: usize = 64 << 10;

/// Owned text, copied in chunks of `TEXT_CHUNK` bytes, each ending on a
/// character's boundary.
impl Schema for String {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(self.capacity());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    fn copy(&self, _: &mut Copier) -> Self {
        self.clone()
    }
    // A chunk of 64 bytes an element, as a rope's.
    fn weigh(&self, budget: &mut usize) {
        *budget = budget.saturating_sub(self.len() / 64);
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        let mut made = p.made.take().map_or_else(|| Self::with_capacity(self.len()), crate::copy::unbox::<Self>);
        while p.at < self.len() {
            let mut end = (p.at + TEXT_CHUNK).min(self.len());
            while !self.is_char_boundary(end) {
                end += 1;
            }
            made.push_str(&self[p.at..end]);
            p.at = end;
            if p.at < self.len() && c.tick() {
                p.made = Some(Box::new(made));
                return None;
            }
        }
        Some(made)
    }
}

impl Schema for num_bigint::BigUint {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(self.iter_u64_digits().len() * size_of::<u64>());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    // Its digits are a vector of its own.
    fn copy(&self, _: &mut Copier) -> Self {
        self.clone()
    }
}

impl Schema for num_bigint::BigInt {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(self.iter_u64_digits().len() * size_of::<u64>());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    // Its digits are a vector of its own.
    fn copy(&self, _: &mut Copier) -> Self {
        self.clone()
    }
}

impl<T: Schema> Schema for [T] {
    fn walk(&self, w: &mut Walk<'_>) {
        w.elements(self.iter());
    }
    fn any(&self) -> Option<&dyn Any> {
        None
    }
    fn settle(&mut self, s: &mut Settle) {
        for item in self.iter_mut() {
            item.settle(s);
        }
    }
}

impl<T: Schema, const N: usize> Schema for [T; N] {
    fn walk(&self, w: &mut Walk<'_>) {
        w.elements(self.iter());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        for item in self.iter_mut() {
            item.settle(s);
        }
    }
    fn copy(&self, c: &mut Copier) -> Self {
        std::array::from_fn(|i| self[i].copy(c))
    }
    fn weigh(&self, budget: &mut usize) {
        super::weigh_elements(N, self.iter(), budget);
    }
    // Element by element, as a sequence's.
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        let made = super::copy_elements(N, |at| &self[at], p, c, || Vec::with_capacity(N), Vec::push)?;
        match made.try_into() {
            Ok(array) => Some(array),
            Err(_) => unreachable!("every element copied"),
        }
    }
}

/// Sequences: an allocation of their capacity, and their elements.
macro_rules! sequences {
    ($($t:ident)::+ $push:ident; $($rest:tt)*) => {
        impl<T: Schema> Schema for $($t)::+<T> {
            fn walk(&self, w: &mut Walk<'_>) {
                w.own(self.capacity() * size_of::<T>());
                w.elements(self.iter());
            }
            fn any(&self) -> Option<&dyn Any> {
                Some(self)
            }
            fn settle(&mut self, s: &mut Settle) {
                for item in self.iter_mut() {
                    item.settle(s);
                }
            }
            fn copy(&self, c: &mut Copier) -> Self {
                self.iter().map(|item| item.copy(c)).collect()
            }
            fn weigh(&self, budget: &mut usize) {
                super::weigh_elements(self.len(), self.iter(), budget);
            }
            // Element by element, each resuming in itself: a step ends
            // where the clock says.
            fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
                super::copy_elements(self.len(), |at| &self[at], p, c, || $($t)::+::<T>::with_capacity(self.len()), |made, copy| made.$push(copy))
            }
        }
        sequences!($($rest)*);
    };
    () => {};
}
sequences!(Vec push; std::collections::VecDeque push_back;);

/// A heap's elements are not reached mutably: making the heap again would
/// run their comparison, which may change them, so they are checked.
impl<T: Schema + Ord> Schema for std::collections::BinaryHeap<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(self.capacity() * size_of::<T>());
        w.elements(self.iter());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        for item in self.iter() {
            s.unreachable(item);
        }
    }
    // Its elements' order is a heap's still: copies compare as they do.
    fn copy(&self, c: &mut Copier) -> Self {
        self.iter().map(|item| item.copy(c)).collect::<Vec<T>>().into()
    }
}

impl<T: Schema> Schema for Option<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        if let Some(value) = self {
            w.value(value);
        }
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        if let Some(value) = self {
            value.settle(s);
        }
    }
    fn copy(&self, c: &mut Copier) -> Self {
        self.as_ref().map(|value| value.copy(c))
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        match self {
            Some(value) => value.copy_step(p, c).map(Some),
            None => Some(None),
        }
    }
    fn weigh(&self, budget: &mut usize) {
        if let Some(value) = self {
            value.weigh(budget);
        }
    }
}

impl<T: Schema, E: Schema> Schema for Result<T, E> {
    fn walk(&self, w: &mut Walk<'_>) {
        match self {
            Ok(value) => w.value(value),
            Err(error) => w.value(error),
        }
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        match self {
            Ok(value) => value.settle(s),
            Err(error) => error.settle(s),
        }
    }
    fn copy(&self, c: &mut Copier) -> Self {
        match self {
            Ok(value) => Ok(value.copy(c)),
            Err(error) => Err(error.copy(c)),
        }
    }
}

impl<T: Schema> Schema for std::ops::Range<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.value(&self.start);
        w.value(&self.end);
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        self.start.settle(s);
        self.end.settle(s);
    }
    fn copy(&self, c: &mut Copier) -> Self {
        self.start.copy(c)..self.end.copy(c)
    }
}

impl<T: Schema> Schema for std::ops::RangeInclusive<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.value(self.start());
        w.value(self.end());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        // Its bounds are reached only by reading them.
        s.unreachable(self.start());
        s.unreachable(self.end());
    }
    fn copy(&self, c: &mut Copier) -> Self {
        self.start().copy(c)..=self.end().copy(c)
    }
}

/// An empty standard hash table points its control bytes at a static of
/// the executable; another holds an allocation of its buckets.
fn hash_table<E>(w: &mut Walk<'_>, capacity: usize) {
    if capacity == 0 {
        w.note(EMPTY_HASH_TABLE);
    } else {
        w.own(capacity * (size_of::<E>() + 1));
    }
}

/// Room for LEN entries in a hash table's copy, and at least one: an empty
/// table would point at the executable's static (`Settle`).
fn table_room(len: usize) -> usize {
    len.max(1)
}

/// Resume a map or set by skipping the entries already copied. An unchanged
/// table iterates in the same order. Saving every entry's address instead
/// doubled the longest step by faulting the list into the save arena at once.
fn copy_items<I, T: 'static>(
    items: impl Iterator<Item = I>,
    p: &mut Partial,
    c: &mut Copier,
    new: impl FnOnce(&mut Copier) -> T,
    mut insert: impl FnMut(&mut T, I, &mut Copier),
) -> Option<T> {
    let mut made = p.made.take().map_or_else(|| new(c), crate::copy::unbox);
    for item in items.skip(p.at) {
        insert(&mut made, item, c);
        p.at += 1;
        if c.tick() {
            p.made = Some(Box::new(made));
            return None;
        }
    }
    Some(made)
}

impl<K: Schema + Eq + std::hash::Hash, V: Schema, S: Schema + std::hash::BuildHasher> Schema for std::collections::HashMap<K, V, S> {
    fn walk(&self, w: &mut Walk<'_>) {
        hash_table::<(K, V)>(w, self.capacity());
        w.value(self.hasher());
        w.elements(self.keys());
        w.elements(self.values());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        if self.capacity() == 0 {
            s.empty_table(|| self.reserve(1));
        }
        s.unreachable(self.hasher());
        for key in self.keys() {
            s.unreachable(key);
        }
        for value in self.values_mut() {
            value.settle(s);
        }
    }
    fn copy(&self, c: &mut Copier) -> Self {
        let mut copy = Self::with_capacity_and_hasher(table_room(self.len()), self.hasher().copy(c));
        for (key, value) in self {
            copy.insert(key.copy(c), value.copy(c));
        }
        copy
    }
    fn weigh(&self, budget: &mut usize) {
        super::weigh_elements(self.len(), self.keys(), budget);
        super::weigh_elements(0, self.values(), budget);
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        let new = |c: &mut Copier| Self::with_capacity_and_hasher(table_room(self.len()), self.hasher().copy(c));
        copy_items(self.iter(), p, c, new, |made, (key, value), c| {
            made.insert(key.copy(c), value.copy(c));
        })
    }
}

impl<K: Schema + Eq + std::hash::Hash, S: Schema + std::hash::BuildHasher> Schema for std::collections::HashSet<K, S> {
    fn walk(&self, w: &mut Walk<'_>) {
        hash_table::<K>(w, self.capacity());
        w.value(self.hasher());
        w.elements(self.iter());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        if self.capacity() == 0 {
            s.empty_table(|| self.reserve(1));
        }
        s.unreachable(self.hasher());
        for key in self.iter() {
            s.unreachable(key);
        }
    }
    fn copy(&self, c: &mut Copier) -> Self {
        let mut copy = Self::with_capacity_and_hasher(table_room(self.len()), self.hasher().copy(c));
        for key in self {
            copy.insert(key.copy(c));
        }
        copy
    }
    fn weigh(&self, budget: &mut usize) {
        super::weigh_elements(self.len(), self.iter(), budget);
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        let new = |c: &mut Copier| Self::with_capacity_and_hasher(table_room(self.len()), self.hasher().copy(c));
        copy_items(self.iter(), p, c, new, |made, key, c| {
            made.insert(key.copy(c));
        })
    }
}

/// A B-tree's nodes, counted by the entries they hold.
impl<K: Schema + Ord, V: Schema> Schema for std::collections::BTreeMap<K, V> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(self.len() * size_of::<(K, V)>());
        w.elements(self.keys());
        w.elements(self.values());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        for key in self.keys() {
            s.unreachable(key);
        }
        for value in self.values_mut() {
            value.settle(s);
        }
    }
    fn copy(&self, c: &mut Copier) -> Self {
        self.iter().map(|(key, value)| (key.copy(c), value.copy(c))).collect()
    }
    fn weigh(&self, budget: &mut usize) {
        super::weigh_elements(self.len(), self.keys(), budget);
        super::weigh_elements(0, self.values(), budget);
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        copy_items(self.iter(), p, c, |_| Self::new(), |made, (key, value), c| {
            made.insert(key.copy(c), value.copy(c));
        })
    }
}

impl<K: Schema + Ord> Schema for std::collections::BTreeSet<K> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(self.len() * size_of::<K>());
        w.elements(self.iter());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        for key in self.iter() {
            s.unreachable(key);
        }
    }
    fn copy(&self, c: &mut Copier) -> Self {
        self.iter().map(|key| key.copy(c)).collect()
    }
    fn weigh(&self, budget: &mut usize) {
        super::weigh_elements(self.len(), self.iter(), budget);
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        copy_items(self.iter(), p, c, |_| Self::new(), |made, key, c| {
            made.insert(key.copy(c));
        })
    }
}

impl<T: Schema + Pointee + ?Sized> Schema for Box<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.own(size_of_val(&**self));
        w.value(&**self);
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, s: &mut Settle) {
        (**self).settle(s);
    }
    fn copy(&self, c: &mut Copier) -> Self {
        (**self).copy_box(c)
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        (**self).copy_box_step(p, c)
    }
    // Its allocation is an element.
    fn weigh(&self, budget: &mut usize) {
        *budget = budget.saturating_sub(1);
        (**self).weigh_pointee(budget);
    }
}

/// Shared pointers: the allocation and its value, the first time the walk
/// meets them; its two counts beside the value. A copy is made once, the
/// first time a copy meets it (`Copier::rc`).
macro_rules! shared {
    ($($t:ident)::+, $copy:ident, $step:ident; $($rest:tt)*) => {
        impl<T: Schema + Pointee + ?Sized> Schema for $($t)::+<T> {
            fn walk(&self, w: &mut Walk<'_>) {
                if w.first_share($($t)::+::as_ptr(self).cast::<u8>() as usize) {
                    w.own(size_of_val(&**self) + 2 * size_of::<usize>());
                    w.value(&**self);
                }
            }
            fn any(&self) -> Option<&dyn Any> {
                Some(self)
            }
            fn settle(&mut self, s: &mut Settle) {
                let address = $($t)::+::as_ptr(self).cast::<u8>() as usize;
                match $($t)::+::get_mut(self) {
                    Some(value) => value.settle(s),
                    None => s.shared(address, &**self),
                }
            }
            fn copy(&self, c: &mut Copier) -> Self {
                (**self).$copy($($t)::+::as_ptr(self).cast::<u8>() as usize, c)
            }
            fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
                (**self).$step($($t)::+::as_ptr(self).cast::<u8>() as usize, p, c)
            }
            // Its allocation is an element.
            fn weigh(&self, budget: &mut usize) {
                *budget = budget.saturating_sub(1);
                (**self).weigh_pointee(budget);
            }
        }
        shared!($($rest)*);
    };
    () => {};
}
shared!(std::rc::Rc, copy_rc, copy_rc_step; std::sync::Arc, copy_arc, copy_arc_step;);

/// A weak pointer's value is its strong pointers' to walk. Its copy points
/// to its value's copy, made now when no copy met it yet, or dangles when
/// the value is gone (`Copier::rc_weak`).
macro_rules! weak {
    ($($t:ident)::+, $copy:ident, $weak:ident; $($rest:tt)*) => {
        impl<T: Schema> Schema for $($t)::+<T> {
            fn walk(&self, _: &mut Walk<'_>) {}
            fn any(&self) -> Option<&dyn Any> {
                Some(self)
            }
            fn settle(&mut self, _: &mut Settle) {}
            fn copy(&self, c: &mut Copier) -> Self {
                // Its value is read through a strong pointer only when no copy
                // met it yet: the count it takes is given back at once.
                let address = self.as_ptr().cast::<u8>() as usize;
                let copied = c.$weak(address, self.strong_count() > 0, |c| {
                    let live = self.upgrade().unwrap_or_else(|| crate::copy::broken("a weak pointer's value gone"));
                    (*live).$copy(address, c)
                });
                copied.unwrap_or_default()
            }
        }
        weak!($($rest)*);
    };
    () => {};
}
weak!(std::rc::Weak, copy_rc, rc_weak; std::sync::Weak, copy_arc, arc_weak;);

impl<T: ?Sized + 'static> Schema for std::marker::PhantomData<T> {
    const LEAF: bool = true;
    fn walk(&self, _: &mut Walk<'_>) {}
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    fn copy(&self, _: &mut Copier) -> Self {
        Self
    }
}

impl<H: 'static> Schema for std::hash::BuildHasherDefault<H> {
    const LEAF: bool = true;
    fn walk(&self, _: &mut Walk<'_>) {}
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    fn copy(&self, _: &mut Copier) -> Self {
        Self::default()
    }
}

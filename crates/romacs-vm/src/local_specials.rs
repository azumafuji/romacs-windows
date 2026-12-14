//! The names a compilation treats as locally special: a file's value-less
//! `(defvar NAME)`s, and those a body declares. Every builder, lazy body and
//! top-level form of a file starts from the same set, so the set is shared
//! and copied only when one of them adds a name. What a closure keeps of it
//! (`Vm::kept_specials`) is then worked out once per set, not per lambda.
use crate::{NameSet, Vm};
use std::sync::Arc;

/// None when empty: a world image holds no empty table behind a pointer.
#[derive(Clone, Default, Debug, romacs_snapshot::Snapshot)]
pub(crate) struct LocalSpecials(Option<Arc<NameSet<String>>>);

impl LocalSpecials {
    /// Add NAME; false when it was there. Copies the set only when another
    /// holder shares it and NAME is new.
    pub(crate) fn insert(&mut self, name: String) -> bool {
        if self.contains(&name) {
            return false;
        }
        Arc::make_mut(self.0.get_or_insert_with(Default::default)).insert(name)
    }
    /// Add OTHER's names: a set with none takes OTHER's itself.
    pub(crate) fn union(&mut self, other: &Self) {
        match (&mut self.0, &other.0) {
            (_, None) => {}
            (None, Some(_)) => self.0 = other.0.clone(),
            (Some(mine), Some(theirs)) => {
                if !Arc::ptr_eq(mine, theirs) && theirs.iter().any(|name| !mine.contains(name)) {
                    Arc::make_mut(mine).extend(theirs.iter().cloned());
                }
            }
        }
    }
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.0.as_ref().is_some_and(|set| set.contains(name))
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    pub(crate) fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |set| set.len())
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = &String> {
        self.0.iter().flat_map(|set| set.iter())
    }
    fn same(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl From<NameSet<String>> for LocalSpecials {
    fn from(names: NameSet<String>) -> Self {
        Self((!names.is_empty()).then(|| Arc::new(names)))
    }
}

/// A declaration made before the symbol exists moves onto its first slot.
/// After `unintern`, a new symbol with the old spelling starts afresh.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Declarations {
    pub(crate) unmade: NameSet<String>,
    revision: u64,
    kept: Option<(LocalSpecials, Arc<[usize]>)>,
}

impl Declarations {
    /// A declaration changed or a name lost its symbol. Invalidate the
    /// closure memo and the display's cached variable slots together.
    pub(crate) fn changed(&mut self) {
        self.revision += 1;
        self.kept = None;
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
}

impl Vm {
    /// `special-variable-p' of SLOT's symbol: declared special now.
    #[inline(always)]
    pub(crate) fn slot_is_special(&self, slot: usize) -> bool {
        self.slots[slot].declared_special
    }
    /// Declare SLOT's symbol special, or not, as the VM's own startup does.
    pub(crate) fn declare_special_slot(&mut self, slot: usize, special: bool) {
        if self.slots[slot].declared_special != special {
            self.slots.set_special(slot, special);
            self.specials.changed();
        }
    }
    /// Declare NAME special even before the initial obarray has its symbol.
    pub(crate) fn declare_special_name(&mut self, name: &str) {
        match self.names.get(name) {
            Some(&slot) => self.declare_special_slot(slot, true),
            None => { self.specials.unmade.insert(name.to_owned()); }
        }
    }
    /// Whether NAME's symbol in the initial obarray is special, made or not
    /// yet: what the compiler asks of a name it binds.
    pub(crate) fn special_name(&self, name: &str) -> bool {
        match self.names.get(name) {
            Some(&slot) => self.slots[slot].declared_special,
            None => self.specials.unmade.contains(name),
        }
    }

    /// The slots of SET's names a closure made under it keeps, sorted by
    /// name: those not special everywhere already (eval.c Fdefvar keeps a
    /// value-less `defvar` in the interpreter environment only for a
    /// variable not yet special). A name with no symbol yet is interned, as
    /// reading it would have.
    pub(crate) fn kept_specials(&mut self, set: &LocalSpecials) -> Arc<[usize]> {
        if set.is_empty() {
            return Arc::from([]);
        }
        if let Some((held, kept)) = &self.specials.kept
            && held.same(set)
        {
            return kept.clone();
        }
        let mut kept = Vec::with_capacity(set.len());
        for name in set.iter() {
            let slot = match self.names.get(name) { Some(&slot) => slot, None => self.slot(name) };
            if !self.slot_is_special(slot) {
                kept.push(slot);
            }
        }
        kept.sort_unstable_by(|&a, &b| self.symbol_names[a].cmp(&self.symbol_names[b]));
        let kept: Arc<[usize]> = kept.into();
        self.specials.kept = Some((set.clone(), kept.clone()));
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_slots_follow_the_declaration_and_its_symbol() {
        let mut vm = Vm::new();
        let name = "test-closure-special";
        let mut local = LocalSpecials::default();
        local.insert(name.to_owned());

        let slot = vm.slot(name);
        let kept = vm.kept_specials(&local);
        assert_eq!(&*kept, &[slot]);
        assert!(Arc::ptr_eq(&kept, &vm.kept_specials(&local)));

        vm.declare_special_name(name);
        assert!(vm.kept_specials(&local).is_empty());

        let table = vm.initial_obarray();
        let symbol = vm.intern(name);
        assert!(vm.obarray_unintern(table, symbol));
        let fresh = vm.slot(name);
        assert_ne!(fresh, slot);
        assert_eq!(&*vm.kept_specials(&local), &[fresh]);
    }
}

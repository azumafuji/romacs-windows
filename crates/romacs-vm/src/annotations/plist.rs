//! Symbol property lists and their owners.
use super::{PlistFault, TailWalk};
use crate::{Result, Value, Vm};

impl Vm {
    pub(crate) fn annotation_plist(&self, mut plist: Value, key: Value) -> Result<Option<Value>> {
        for _ in 0..=self.list_limit() {
            if plist == Value::NIL {
                return Ok(None);
            }
            let (k, tail) = self.cons_pair(plist)?;
            if tail == Value::NIL {
                return Ok(None);
            }
            let (v, tail) = self.cons_pair(tail)?;
            if k == key {
                return Ok(Some(v));
            }
            plist = tail;
        }
        Err("circular list".into())
    }
    /// The slot holding SYMBOL's own data (a positioned one's under the flag); nil and t's
    /// live in the slots named "nil" and "t", as their function cells do (`prim/leaf/symbol_cells.rs`).
    /// `None` means nil/t before anything was stored there, i.e. an empty plist.
    pub(crate) fn plist_owner(&self, symbol: Value) -> Result<Option<usize>> {
        let symbol = self.sympos_bare(symbol);
        if symbol == Value::NIL || symbol == Value::TRUE {
            let name = if symbol == Value::NIL { "nil" } else { "t" };
            return Ok(self.names.get(name).copied());
        }
        if symbol.tag() != 7 || symbol == Value::UNBOUND {
            return Err("symbol required".into());
        }
        let slot = symbol.index(7)?.checked_sub(1).ok_or("symbol required")?;
        if slot >= self.slots.len() {
            return Err("symbol required".into());
        }
        Ok(Some(slot))
    }
    pub(crate) fn plist_owner_mut(&mut self, symbol: Value) -> Result<usize> {
        if symbol == Value::NIL || symbol == Value::TRUE {
            return Ok(self.slot(if symbol == Value::NIL { "nil" } else { "t" }));
        }
        Ok(self.plist_owner(symbol)?.expect("non-nil symbols own a slot"))
    }
    /// GNU `Fsymbol_plist` (data.c:818) after `CHECK_SYMBOL`: the plist owned by
    /// the symbol OBJECT. Two symbols sharing a name never share it.
    pub(crate) fn symbol_plist(&self, symbol: Value) -> Result<Value> {
        Ok(self.plist_owner(symbol)?.map_or(Value::NIL, |slot| self.slots[slot].plist))
    }
    /// GNU `Fsetplist` (data.c:1029) after `CHECK_SYMBOL`: install NEWPLIST
    /// unchecked, exactly as given.
    pub(crate) fn set_symbol_plist(&mut self, symbol: Value, plist: Value) -> Result<Value> {
        if self.tracking.is_some() {
            self.tracked_property(symbol, None, crate::world::Access::Write, None);
        }
        let slot = self.plist_owner_mut(symbol)?;
        self.command_set.plist_written(slot);
        self.slots[slot].plist = plist;
        self.slots[slot].builtin_plist_pending = false;
        Ok(plist)
    }
    pub(super) fn annotation_symbol_plist(&self, symbol: Value) -> Result<Value> {
        self.symbol_plist(symbol)
    }
    /// GNU `plist_get` (fns.c:2632): `eq` keys, `FOR_EACH_TAIL_SAFE`, so a
    /// malformed or circular plist answers nil instead of signalling.
    pub(crate) fn plist_lookup(&self, plist: Value, key: Value) -> Value {
        let mut walk = TailWalk::new(plist);
        let mut tail = plist;
        // A tail that is no cons ends the walk; testing the tag first spares
        // the error `cons_pair' would format for it.
        while tail.index_if(3).is_some() && let Ok((k, rest)) = self.cons_pair(tail) {
            let Some((v, next)) = rest.index_if(3).and_then(|_| self.cons_pair(rest).ok()) else { break };
            if self.lisp_eq(k, key) {
                return v;
            }
            tail = next;
            if walk.cycle(tail) {
                break;
            }
        }
        Value::NIL
    }
    /// A property from the symbol's own plist, as VM-internal readers take
    /// it; `get` also reads `overriding-plist-environment` (`get_property`).
    pub(crate) fn symbol_property(&self, symbol: Value, key: Value) -> Result<Value> {
        Ok(self.plist_lookup(self.symbol_plist(symbol)?, key))
    }
    /// `put` for VM-internal callers, faults flattened to text.
    pub(crate) fn put_symbol_property(&mut self, symbol: Value, key: Value, value: Value) -> Result<Value> {
        self.put_symbol_property_checked(symbol, key, value).map_err(|fault| match fault {
            PlistFault::Symbol(_) => "symbol required".to_owned(),
            PlistFault::Plistp(_) => "plistp".to_owned(),
            PlistFault::Circular(_) => "circular list".to_owned(),
        })
    }
    /// GNU `Fput` (fns.c:2734) over `plist_put` (fns.c:2703): replace an
    /// existing value in place, else append (KEY VALUE) at the END. A tail
    /// that is not a proper plist signals `plistp` with the whole plist; a
    /// cycle signals `circular-list` with the tail `FOR_EACH_TAIL` stopped at.
    pub(crate) fn put_symbol_property_checked(
        &mut self,
        symbol: Value,
        key: Value,
        value: Value,
    ) -> std::result::Result<Value, PlistFault> {
        if self.tracking.is_some() {
            self.tracked_property(symbol, Some(key), crate::world::Access::Write, Some(value));
        }
        let owner = self.plist_owner_mut(symbol).map_err(|_| PlistFault::Symbol(symbol))?;
        self.command_set.plist_written(owner);
        loop {
            let plist = self.slots[owner].plist;
            let mut walk = TailWalk::new(plist);
            let mut prev = None;
            let mut tail = plist;
            let mut immutable = false;
            while let Some((k, rest)) = self.cons_pair_if(tail) {
                let Some((_, next)) = self.cons_pair_if(rest) else { break };
                if self.lisp_eq(k, key) {
                    if Self::image_value(rest) {
                        immutable = true;
                        break;
                    }
                    self.conses.set_car(rest.index(3).expect("private cons"), value);
                    self.slots.mark_written_since_restore(owner);
                    return Ok(value);
                }
                prev = Some(rest);
                tail = next;
                if walk.cycle(tail) {
                    return Err(PlistFault::Circular(tail));
                }
            }
            if !immutable {
                if tail != Value::NIL {
                    return Err(PlistFault::Plistp(plist));
                }
                if !prev.is_some_and(Self::image_value) {
                    // No collection can run inside a primitive (pacing is
                    // checked only at strand wait points), and nothing read
                    // before this allocation is used after it except `prev`,
                    // a cons index the allocation does not move.
                    let cell = self.list_value(&[key, value]);
                    match prev {
                        None => self.slots[owner].plist = cell,
                        Some(prev) => {
                            self.conses.set_cdr(prev.index(3).expect("private cons"), cell);
                            self.slots.mark_written_since_restore(owner);
                        }
                    }
                    return Ok(value);
                }
            }
            // A mapped code image's plist is immutable: give the symbol a
            // private copy of the proper prefix, then repeat on the copy,
            // which has no image cells left to mutate.
            let copy = self.copy_plist_prefix(plist);
            self.slots[owner].plist = copy;
        }
    }
    /// Fresh conses for every cell of PLIST up to its first non-cons tail,
    /// which is kept. Bounded by the heap size, so a cycle cannot hang it.
    fn copy_plist_prefix(&mut self, plist: Value) -> Value {
        let mut cars = Vec::new();
        let mut tail = plist;
        for _ in 0..=self.list_limit() {
            let Ok((car, cdr)) = self.cons_pair(tail) else { break };
            cars.push(car);
            tail = cdr;
        }
        let mut out = tail;
        for car in cars.into_iter().rev() {
            let cell = self.alloc_cons(car, out);
            out = cell;
        }
        out
    }
}

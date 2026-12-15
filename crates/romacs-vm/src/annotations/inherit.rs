//! Sticky property inheritance for insert-and-inherit.
use super::Place;
use crate::properties::{Key, Plist, PropList, same_plist};
use crate::store_val::{StorePool, StoreVal};
use crate::text_access::{TextMut, TextRef};
use crate::{Primitive, Result, Value, Vm};

#[derive(Clone, Copy)]
enum Join { Start, Interior, Boundary }

struct Side {
    pairs: PropList,
    front: Value,
    rear: Value,
}

#[derive(Default)]
struct Inherited {
    pairs: PropList,
    fronts: Vec<Value>,
    rears: Vec<Value>,
}

impl TextRef<'_> {
    /// Neighbours in the whole text, including text hidden by narrowing.
    fn insertion_sides(self, pool: &StorePool) -> (PropList, PropList, Join) {
        let at = self.point().0;
        let set = |i| self.prop_store().props_ref_at(i).map(|(s, _)| s);
        let left = at.checked_sub(1).and_then(set);
        let right = if at < self.len_bytes() { set(at) } else { None };
        let join = if at == 0 { Join::Start }
            else if at < self.len_bytes() && left == right { Join::Interior }
            else { Join::Boundary };
        (Place::store(left, pool).pairs(), Place::store(right, pool).pairs(), join)
    }
}

impl Inherited {
    /// Only a present right value competes with an explicit nil on the left.
    /// Read a side's sticky lists only when that side can affect the result.
    fn include(
        &mut self, key: Key, left: &Side, right: &Side, default: Option<bool>,
        member: impl Fn(Value) -> Result<bool>,
    ) -> Result<()> {
        let previous = match left.pairs.property(key) {
            Some(v) if !member(left.rear)? && default != Some(true) => Some(v),
            _ => None,
        };
        let use_right = member(right.front)? || default == Some(false);
        let next = if use_right { right.pairs.property(key) } else { None };
        let (value, side) = if let Some(value) = previous.filter(|&v| v != Value::NIL || next.is_none()) {
            (value, left)
        } else if let Some(value) = next {
            (value, right)
        } else {
            if use_right {
                self.fronts.push(key.symbol());
                if member(right.rear)? { self.rears.push(key.symbol()); }
            }
            return Ok(());
        };
        if member(side.front)? { self.fronts.push(key.symbol()); }
        if member(side.rear)? { self.rears.push(key.symbol()); }
        self.pairs.push((key, value));
        Ok(())
    }
}

impl Vm {
    fn annotation_member(&self, key: Key, value: Value) -> Result<bool> {
        if value == Value::NIL { return Ok(false); }
        if !value.tag_is(3) { return Ok(true); }
        self.conses().checked_list_length(value)?;
        Ok(self.list_prefix(value).any(|s| s == key.symbol()))
    }

    fn annotation_nonsticky(&self, key: Key) -> Result<Option<bool>> {
        let Some(slot) = self.names.get("text-property-default-nonsticky") else {
            return Ok(["composition", "syntax-table", "display"]
                .iter()
                .any(|name| self.property_key(name) == Some(key))
                .then_some(true));
        };
        let defaults = self.var(*slot);
        self.conses().checked_list_length(defaults)?;
        for entry in self.list_prefix(defaults) {
            let (symbol, flag) = self.cons_pair(entry)?;
            if symbol == key.symbol() { return Ok(Some(flag != Value::NIL)); }
        }
        Ok(None)
    }

    /// A sticky interior run may keep its original plist.
    fn keep_sticky_run(&self, side: &Side) -> Result<bool> {
        if side.rear != Value::NIL && !side.rear.tag_is(3) { return Ok(false); }
        if side.front == Value::NIL || side.front.tag_is(3) {
            for &(key, _) in &side.pairs {
                if !self.annotation_member(key, side.front)?
                    && (self.annotation_member(key, side.rear)? || self.annotation_nonsticky(key)?.is_some())
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn annotation_inherited(&mut self, left: PropList, right: PropList, join: Join) -> Result<PropList> {
        if left.is_empty() && right.is_empty() { return Ok(left); }
        let side = |pairs: PropList| -> Result<Side> {
            let front = self.annotation_resolve(&pairs, Key::FRONT_STICKY.symbol())?;
            let rear = self.annotation_resolve(&pairs, Key::REAR_NONSTICKY.symbol())?;
            Ok(Side { pairs, front, rear })
        };
        let (left, right) = (side(left)?, side(right)?);
        if matches!(join, Join::Interior) && left.pairs == right.pairs && self.keep_sticky_run(&left)? {
            return Ok(left.pairs);
        }
        let mut out = Inherited::default();
        let left_only = left.pairs.iter().filter(|(key, _)| right.pairs.property(*key).is_none());
        for &(key, _) in right.pairs.iter().chain(left_only) {
            if key == Key::FRONT_STICKY || key == Key::REAR_NONSTICKY { continue; }
            out.include(key, &left, &right, self.annotation_nonsticky(key)?, |list| self.annotation_member(key, list))?;
        }
        if !out.rears.is_empty() {
            out.pairs.insert(0, (Key::REAR_NONSTICKY, self.list_value(&out.rears)));
        }
        let category_front = if let Some(category) = out.pairs.property(Key::CATEGORY) {
            let plist = self.symbol_plist(category)?;
            self.conses().find_plist_value(plist, |k| k == Key::FRONT_STICKY.symbol())? == Value::TRUE
        } else { false };
        if !out.fronts.is_empty() && !category_front {
            out.pairs.insert(0, (Key::FRONT_STICKY, self.list_value(&out.fronts)));
        }
        // GNU keeps the side it extends when the merged plist is equal.
        let side = if matches!(join, Join::Start) { right.pairs } else { left.pairs };
        Ok(if same_plist(&out.pairs, &side) { side } else { out.pairs })
    }

    /// Insert the arguments at point, then graft the inherited properties
    /// unless this insertion supplied the entire text.
    pub(crate) fn annotation_insert_inherit(&mut self, start: usize, n: usize, before: bool) -> Result<Value> {
        let index = self.buffer_index()?;
        let text = self.text_at(index)?;
        let (at, len) = (text.point().0, text.len_bytes());
        let (left, right, join) = text.insertion_sides(&self.store_pool);
        let inherited = self.annotation_inherited(left, right, join)?;
        let uninterned = inherited.iter().any(|&(k, _)| self.is_uninterned_key(k));
        let stored: Vec<(Key, StoreVal)> = inherited.into_iter().map(|(k, v)| (k, self.intern_store_val(v))).collect();
        self.buffer_primitive(if before { Primitive::InsertBeforeMarkers } else { Primitive::Insert }, start, n)?;
        if len > 0 {
            let text = self.text_at_mut(index)?;
            let range = at..text.read().point().0;
            match text {
                TextMut::Multibyte(b) => b.prop_inherit(range, &stored, uninterned),
                TextMut::Unibyte(b) => b.prop_inherit(range, &stored, uninterned),
            }
        }
        Ok(Value::NIL)
    }
}

//! Sticky property inheritance for insert-and-inherit.
use crate::data::Object;
use crate::properties::{Key, Plist, same_plist};
use crate::store_val::{StoreVal, key_from_store};
use crate::{Primitive, Result, Value, Vm};

impl Vm {
    fn annotation_member(&self, key: Key, value: Value) -> Result<bool> {
        if value == Value::NIL {
            return Ok(false);
        }
        if value.tag() != 3 {
            return Ok(true);
        }
        Ok(self.list_values(value)?.contains(&key.symbol()))
    }
    fn annotation_nonsticky(&self, key: Key) -> Result<Option<bool>> {
        let Some(slot) = self.names.get("text-property-default-nonsticky") else {
            return Ok(["composition", "syntax-table", "display"]
                .iter()
                .any(|name| self.property_key(name) == Some(key))
                .then_some(true));
        };
        for entry in self.list_values(self.var(*slot))? {
            let (symbol, flag) = self.cons_pair(entry)?;
            if symbol == key.symbol() {
                return Ok(Some(flag != Value::NIL));
            }
        }
        Ok(None)
    }
    /// A sticky interior run may keep its original plist.
    fn keep_sticky_run(&self, pairs: &[(Key, Value)], front: Value, rear: Value) -> Result<bool> {
        if rear != Value::NIL && rear.tag() != 3 { return Ok(false); }
        if front == Value::NIL || front.tag() == 3 {
            for &(key, _) in pairs {
                if !self.annotation_member(key, front)?
                    && (self.annotation_member(key, rear)? || self.annotation_nonsticky(key)?.is_some())
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn annotation_inherited(
        &mut self,
        left: Vec<(Key, Value)>,
        right: Vec<(Key, Value)>,
        same_run: bool,
        at_start: bool,
    ) -> Result<Vec<(Key, Value)>> {
        let front = Key::FRONT_STICKY.symbol();
        let rear = Key::REAR_NONSTICKY.symbol();
        let left_front = self.annotation_resolve(&left, front)?;
        let left_rear = self.annotation_resolve(&left, rear)?;
        let right_front = self.annotation_resolve(&right, front)?;
        let right_rear = self.annotation_resolve(&right, rear)?;
        if same_run && left == right && self.keep_sticky_run(&left, left_front, left_rear)? {
            return Ok(left);
        }
        let mut out = vec![];
        let mut fronts = vec![];
        let mut rears = vec![];
        let left_only = left.iter().filter(|(key, _)| right.property(*key).is_none());
        for &(key, _) in right.iter().chain(left_only) {
            if key == Key::FRONT_STICKY || key == Key::REAR_NONSTICKY { continue; }
            let default = self.annotation_nonsticky(key)?;
            let from_left = match left.property(key) {
                Some(v) if !self.annotation_member(key, left_rear)? && default != Some(true) => Some(v),
                _ => None,
            };
            let use_right = self.annotation_member(key, right_front)? || default == Some(false);
            let from_right = if use_right { right.property(key) } else { None };
            // Only a present right value competes with an explicit nil on the left.
            let (value, front, rear) = if let Some(value) = from_left.filter(|&v| v != Value::NIL || from_right.is_none()) {
                (value, left_front, left_rear)
            } else if let Some(value) = from_right {
                (value, right_front, right_rear)
            } else {
                if use_right {
                    fronts.push(key.symbol());
                    if self.annotation_member(key, right_rear)? { rears.push(key.symbol()); }
                }
                continue;
            };
            if self.annotation_member(key, front)? { fronts.push(key.symbol()); }
            if self.annotation_member(key, rear)? { rears.push(key.symbol()); }
            out.push((key, value));
        }
        self.add_sticky_lists(&mut out, &fronts, &rears)?;
        // GNU keeps the side it extends when the merged plist is equal.
        let side = if at_start { right } else { left };
        Ok(if same_plist(&out, &side) { side } else { out })
    }

    fn add_sticky_lists(&mut self, out: &mut Vec<(Key, Value)>, front: &[Value], rear: &[Value]) -> Result<()> {
        if !rear.is_empty() {
            out.insert(0, (Key::REAR_NONSTICKY, self.list_value(rear)));
        }
        let category_front = if let Some(category) = out.property(Key::CATEGORY) {
            self.annotation_plist(self.annotation_symbol_plist(category)?, Key::FRONT_STICKY.symbol())? == Some(Value::TRUE)
        } else {
            false
        };
        if !front.is_empty() && !category_front {
            out.insert(0, (Key::FRONT_STICKY, self.list_value(front)));
        }
        Ok(())
    }

    /// insert-and-inherit's storage: the arguments at point, inheriting the
    /// sticky properties around it, before the markers there with BEFORE.
    pub(crate) fn annotation_insert_inherit(&mut self, start: usize, n: usize, before: bool) -> Result<Value> {
        let index = self.buffer_index()?;
        let (at, len, left, right, same_run) = {
            let store_pairs = |store: &crate::text::StoreBuf, pos: usize| -> Vec<(Key, Value)> {
                store.props_ref_at(pos).map_or_else(Vec::new, |(s, _)| {
                    s.props().iter().map(|p| (key_from_store(p.key), self.store_pool.resolve(&p.value))).collect()
                })
            };
            let (store, at, len) = match &self.objects[index] {
                Object::Buffer(t) => (t.store(), t.point.0, t.len_bytes()),
                Object::ByteBuffer(b) => (b.store(), b.point.0, b.len_bytes()),
                _ => return Err("text buffer required".into()),
            };
            // The neighbours are the whole text's, a narrowing's edges included.
            let same_run = at > 0 && at < len && store.props_ref_at(at - 1).map(|(s, _)| s) == store.props_ref_at(at).map(|(s, _)| s);
            let left = if at > 0 { store_pairs(store, at - 1) } else { vec![] };
            let right = if at < len { store_pairs(store, at) } else { vec![] };
            (at, len, left, right, same_run)
        };
        let inherited = if left.is_empty() && right.is_empty() {
            vec![]
        } else {
            self.annotation_inherited(left, right, same_run, at == 0)?
        };
        let uninterned = inherited.iter().any(|&(k, _)| self.is_uninterned_key(k));
        let inherited_sv: Vec<(Key, StoreVal)> = inherited.into_iter().map(|(k, v)| (k, self.intern_store_val(v))).collect();
        self.buffer_primitive(if before { Primitive::InsertBeforeMarkers } else { Primitive::Insert }, start, n)?;
        if len > 0 { // graft_intervals_into_buffer: merged unless the whole buffer's, even into nothing
            match self.objects.entry_mut(index) {
                Object::Buffer(t) => {
                    let end = t.point.0;
                    t.prop_inherit(at..end, &inherited_sv, uninterned);
                }
                Object::ByteBuffer(b) => {
                    let end = b.point.0;
                    b.prop_inherit(at..end, &inherited_sv, uninterned);
                }
                _ => unreachable!(),
            }
        }
        Ok(Value::NIL)
    }
}

//! Primitive access to pairs, vectors, numbers, equality and hashes.
use super::{Fault, Leaf, Value, Vm, data, hash};
use crate::numbers::bignum_ops::{IntResult, NumRef};
use crate::prim::Out;

/// A nonnegative fixnum for a host argument checked with `natnump`.
pub(crate) fn natural_number(value: Value) -> std::result::Result<u64, Fault> {
    value.integer_value().and_then(|n| u64::try_from(n).ok()).ok_or_else(|| Fault::Wrong("natnump", value))
}

/// `substring` resolves a negative index from the end. Check both argument
/// types before reporting a bad range.
pub(crate) fn substring_range(string: Value, start: Value, end: Value, size: usize) -> Result<std::ops::Range<usize>, Fault> {
    let index = |v: Value, default| -> Result<Option<usize>, Fault> {
        if v == Value::NIL { return Ok(Some(default)); }
        let n = v.integer_value().ok_or_else(|| Fault::Wrong("integerp", v))?;
        let magnitude = usize::try_from(n.unsigned_abs()).ok();
        Ok(if n < 0 { magnitude.and_then(|m| size.checked_sub(m)) } else { magnitude })
    };
    match (index(start, 0)?, index(end, size)?) {
        (Some(from), Some(to)) if from <= to && to <= size => Ok(from..to),
        _ => Err(Fault::Range3(string, start, end)),
    }
}

impl Leaf<'_> {
    #[inline]
    pub fn pair(&self, v: Value) -> Option<(Value, Value)> {
        if v.tag() != 3 { return None; }
        // A match, not `or_else': the closure would not inline here.
        match self.vm.private_cons(v) {
            Some(pair) => Some(pair),
            None => self.vm.cons_pair(v).ok(),
        }
    }
    #[inline]
    pub fn cons(&mut self, car: Value, cdr: Value) -> Value {
        self.vm.alloc_cons(car, cdr)
    }

    pub(crate) fn list(&mut self, items: &[Value]) -> Value {
        self.vm.list_value(items)
    }

    /// The elements of LIST, as `list_elements_into` reads them.
    pub(crate) fn list_elements(&mut self, list: Value) -> std::result::Result<Vec<Value>, Fault> {
        self.list_elements_into(list, Vec::new())
    }

    /// GNU `FOR_EACH_TAIL` (lisp.h:5839) then `CHECK_LIST_END (tail, tail)`: the
    /// elements of LIST appended to VALUES, `(wrong-type-argument listp
    /// TERMINATOR)` for a dotted list, and `(circular-list TAIL)` naming the tail
    /// at which Brent's check fired (the tortoise teleports at power-of-two
    /// multiples of 4096 steps). Quit is polled every 4096 steps; nothing is
    /// made from the elements yet.
    pub(crate) fn list_elements_into(&mut self, list: Value, mut values: Vec<Value>) -> std::result::Result<Vec<Value>, Fault> {
        let (mut tail, mut tortoise, mut steps) = (list, list, 0u64);
        while let Some((car, rest)) = self.pair(tail) {
            values.push(car);
            tail = rest;
            if tail == tortoise { return Err(Fault::Circular(tail)); }
            steps += 1;
            if steps.is_multiple_of(4096) {
                if steps.is_power_of_two() { tortoise = tail; }
                self.quittable(Leaf::native_poll)?;
            }
        }
        if tail != Value::NIL {
            return Err(Fault::Wrong("listp", tail));
        }
        Ok(values)
    }

    /// Intern keys as supplied, including the leading colon on keywords.
    pub(crate) fn plist(&mut self, items: &[(&str, Value)]) -> Value {
        items.iter().rev().fold(Value::NIL, |tail, (key, value)| {
            let key = self.intern(key);
            let tail = self.cons(*value, tail);
            self.cons(key, tail)
        })
    }

    pub(crate) fn plist_value(&self, mut plist: Value, key: Value) -> Value {
        for _ in 0..self.list_limit() {
            let Some((k, rest)) = self.pair(plist) else { break };
            let Some((v, rest)) = self.pair(rest) else { break };
            if k == key { return v; }
            plist = rest;
        }
        Value::NIL
    }

    pub fn setcar(&mut self, v: Value, value: Value) -> std::result::Result<Value, Fault> {
        self.set_pair(v, value, true)
    }
    pub fn setcdr(&mut self, v: Value, value: Value) -> std::result::Result<Value, Fault> {
        self.set_pair(v, value, false)
    }
    fn set_pair(
        &mut self,
        v: Value,
        value: Value,
        car: bool,
    ) -> std::result::Result<Value, Fault> {
        // Image and frozen conses are readable, never writable.
        if Vm::image_value(v) && v.tag() == 3 {
            return Err(self.read_only(v));
        }
        let i = v
            .index_if(3)
            .filter(|&i| i < self.vm.conses.len())
            .ok_or_else(|| Fault::Wrong("consp", v))?;
        if car {
            self.vm.conses.set_car(i, value);
        } else {
            self.vm.conses.set_cdr(i, value);
        }
        Ok(value)
    }

    pub fn list_limit(&self) -> usize {
        self.vm.list_limit()
    }

    pub fn vector(&mut self, values: &[Value]) -> Value {
        self.vm
            .allocate_object(data::Object::Vector(values.to_vec()))
    }
    /// Allocate a vector that takes VALUES without copying (make-vector
    /// reserves fallibly, so a large vector is never held twice).
    pub fn vector_from(&mut self, values: Vec<Value>) -> Value {
        self.vm.allocate_object(data::Object::Vector(values))
    }

    /// The vector's slots, read in place.
    pub(crate) fn vector_slots(&self, vector: Value) -> Option<&[Value]> {
        match self.vm.object_if(vector) {
            Some(data::Object::Vector(slots)) => Some(&slots[..]),
            _ => None,
        }
    }
    /// The vector's slots, to rewrite in place through the write barrier
    /// (`Table::elements_mut`). Frozen and image vectors are read-only.
    pub(crate) fn vector_slots_mut(&mut self, vector: Value) -> std::result::Result<&mut [Value], Fault> {
        let len = self.vector_len(vector)?;
        let i = self.writable_object(vector)?;
        self.vm.objects.elements_mut(i, 0..len).map_err(|_| Fault::Wrong("vectorp", vector))
    }

    pub fn vector_values(&self, v: Value) -> std::result::Result<Vec<Value>, Fault> {
        self.vector_slots(v).map(<[Value]>::to_vec).ok_or_else(|| Fault::Wrong("vectorp", v))
    }
    pub fn is_vector(&self, v: Value) -> bool {
        self.vector_slots(v).is_some()
    }
    pub fn vector_len(&self, v: Value) -> std::result::Result<usize, Fault> {
        self.vector_slots(v).map(<[Value]>::len).ok_or_else(|| Fault::Wrong("vectorp", v))
    }
    pub fn vector_get(&self, v: Value, index: Value) -> std::result::Result<Value, Fault> {
        let n = index.integer_value().ok_or_else(|| Fault::Wrong("integerp", index))?;
        let slots = self.vector_slots(v).ok_or_else(|| Fault::Wrong("vectorp", v))?;
        usize::try_from(n).ok().and_then(|i| slots.get(i).copied()).ok_or_else(|| Fault::Range(v, index))
    }
    pub fn vector_set(
        &mut self,
        v: Value,
        index: Value,
        value: Value,
    ) -> std::result::Result<Value, Fault> {
        let n = index
            .integer_value()
            .ok_or_else(|| Fault::Wrong("integerp", index))?;
        if !self.is_vector(v) {
            return Err(Fault::Wrong("vectorp", v));
        }
        let object = self.writable_object(v)?;
        let slot = usize::try_from(n).map_err(|_| Fault::Range(v, index))?;
        self.vm.objects.update_element(object, slot, value).map_err(|_| Fault::Range(v, index))?;
        Ok(value)
    }

    /// GNU `substring`: type-check ARRAY, normalize its bounds and
    /// copy the requested elements or characters once.
    pub(crate) fn substring(&mut self, array: Value, from: Value, to: Value) -> Out {
        let source = self.vm.array_source(array).ok_or_else(|| Fault::Wrong("arrayp", array))?;
        let range = substring_range(array, from, to, source.len())?;
        let copied = source.copy(range);
        let result = self.vm.copied(copied);
        Ok(self.vm.allocate_object(result))
    }

    /// The three-part form is HI * 2^40 + MID * 2^16 + LO. For a u32
    /// result HI must vanish. An invalid LO leaves the two-part HI.MID.
    fn cons_code(&self, hi: Value, tail: Value) -> Option<u32> {
        let high = u16::try_from(hi.integer_value()?).ok()?;
        let (middle, low) = self.pair(tail).unwrap_or((tail, Value::NIL));
        let middle = u16::try_from(middle.integer_value()?).ok()?;
        let (upper, lower) = match low.integer_value().and_then(|n| u16::try_from(n).ok()) {
            Some(lo) if high == 0 => (middle, lo),
            Some(_) => return None,
            None => (high, middle),
        };
        Some((u32::from(upper) << 16) | u32::from(lower))
    }

    /// GNU data.c `cons_to_unsigned` into a 32-bit field, shared by
    /// character sets, user IDs and group IDs.
    pub(crate) fn cons_to_u32(&self, v: Value) -> Result<u32, Fault> {
        let value = if let Some((hi, tail)) = self.pair(v) {
            self.cons_code(hi, tail)
        } else if let Some(n) = v.integer_value() {
            u32::try_from(n).ok()
        } else if let Some(data::Object::Float(n)) = self.vm.object_if(v) {
            crate::numbers::exact_unsigned(*n).and_then(|code| u32::try_from(code).ok())
        } else { None };
        value.ok_or_else(|| Fault::Error("Not an in-range integer, integral float, or cons of integers".into()))
    }

    /// Owned integer payload: no arena borrow escapes the leaf boundary.
    pub fn bigint_value(&self, v: Value) -> Option<num_bigint::BigInt> { self.vm.bigint_value(v) }
    pub(crate) fn bignum_ref(&self, v: Value) -> Option<&crate::data::Bignum> { self.vm.bignum_ref(v) }
    pub(crate) fn int_ref(&self, v: Value) -> Option<crate::numbers::bignum_ops::IntRef<'_>> { self.vm.int_ref(v) }
    pub fn bigint(&mut self, n: num_bigint::BigInt) -> Value { self.vm.bigint(n) }

    /// Materialize an exact arithmetic result after releasing the borrowed operands.
    #[inline]
    pub(crate) fn int_result(&mut self, n: IntResult) -> Value { self.vm.int_result(n) }
    pub fn float(&mut self, value: f64) -> Value { self.vm.allocate_float(value) }

    /// `floatp`: where `float_value` answers, with no error built.
    pub fn is_float(&self, v: Value) -> bool {
        matches!(self.vm.object_if(v), Some(data::Object::Float(_)))
    }
    pub fn float_value(&self, v: Value) -> std::result::Result<f64, Fault> {
        match self.vm.object_if(v) {
            Some(data::Object::Float(n)) => Ok(*n),
            _ => Err(Fault::Wrong("floatp", v)),
        }
    }
    /// A fixnum or float for display and motion calculations.
    pub(crate) fn number_value(&self, v: Value) -> Option<f64> {
        self.vm.number_value(v)
    }
    pub(crate) fn numeric_ref(&self, v: Value) -> Option<NumRef<'_>> {
        self.vm.numeric_ref(v)
    }
    pub(crate) fn numeric_operand(&self, v: Value) -> Result<Option<NumRef<'_>>, Fault> {
        self.vm.numeric_operand(v).map_err(Fault::Error)
    }
    /// GNU `CHECK_NUMBER` accepts integers and floats, never markers.
    pub(crate) fn number(&self, v: Value) -> std::result::Result<NumRef<'_>, Fault> {
        self.numeric_ref(v).ok_or_else(|| Fault::Wrong("numberp", v))
    }
    pub fn eq(&self, a: Value, b: Value) -> bool {
        self.vm.lisp_eq(a, b)
    }
    pub fn eql(&self, a: Value, b: Value) -> bool {
        self.vm.eql(a, b)
    }
    /// Reuses GNU-compatible cycle/depth handling, preserving its typed errors.
    pub fn equal(&self, a: Value, b: Value) -> std::result::Result<bool, hash::HashFault> {
        self.vm.equal(a, b)
    }
    pub fn equal_including_properties(&self, a: Value, b: Value) -> std::result::Result<bool, hash::HashFault> {
        self.vm.equal_including_properties(a, b)
    }

    pub fn sxhash(&self, value: Value) -> Value {
        let hash = self.vm.public_sxhash::<false>(value).unwrap_or_else(|| unreachable!());
        Self::sxhash_fixnum(hash)
    }
    pub fn sxhash_quittable(&mut self, value: Value) -> Out {
        match self.vm.public_sxhash::<true>(value) {
            Some(hash) => Ok(Self::sxhash_fixnum(hash)),
            None => self.finish_sxhash_stop(value),
        }
    }
    #[cold]
    #[inline(never)]
    fn finish_sxhash_stop(&mut self, value: Value) -> Out {
        self.quittable(Self::native_poll)?;
        Ok(self.sxhash(value))
    }
    fn sxhash_fixnum(hash: u64) -> Value {
        Value::fixnum((hash & ((1u64 << 60) - 1)).cast_signed()).unwrap_or_else(|| unreachable!())
    }

    pub fn sxhash_eq(&mut self, value: Value) -> Out {
        const MASK: u64 = (1 << 60) - 1;
        if !matches!(value.tag(), 0 | 3 | 4 | 5) || value == Value::NIL {
            return Ok(Value::integer((value.0 & MASK).cast_signed()).unwrap());
        }
        let slot = self.vm.slot("#:vm2-sxhash-eq");
        if self.vm.var(slot) == Value::UNBOUND {
            let table = hash::HashTable::new_local_bindings();
            let cell_value = self.vm.allocate_object(data::Object::HashTable(Box::new(table)));
            self.vm.set_var(slot, cell_value);
        }
        let table = self.vm.var(slot);
        if let Some(hash) = self.vm.declaration_hash_get(table, value).map_err(Fault::Error)? {
            return Ok(hash);
        }
        let counter = self.vm.slot("#:vm2-next-eq-hash");
        let hash = self.vm.var(counter).integer_value().unwrap_or(0);
        let value_hash = Value::integer(hash).map_err(Fault::Error)?;
        self.vm.set_var(counter, Value::integer(((hash.cast_unsigned() + 1) & MASK).cast_signed()).unwrap());
        self.vm.declaration_hash_put(table, value, value_hash).map_err(Fault::Error)?;
        Ok(value_hash)
    }
}

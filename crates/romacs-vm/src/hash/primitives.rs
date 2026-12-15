//! Lisp hash operations, reader syntax, printing and fault conversion.
use super::{HashFault, HashTable, Hashed, Native, Test, Weakness};
use crate::{Primitive, Result, Value, Vm, data};

/// GNU's index cannot exceed 2^31 - 1 buckets: `:size` 2^30 and above fail.
const MAXIMUM_SIZE: i64 = 1 << 30;

/// GNU `Fmake_hash_table`: pairs are consumed from the end, so the first
/// occurrence of a keyword wins and the last invalid keyword is reported.
fn hash_table_options(symbol_names: &[String], args: &[Value]) -> Hashed<(Value, Value, Value)> {
    if args.len() % 2 == 1 {
        return Err(HashFault::Error("Odd number of arguments", None));
    }
    let (mut test, mut weakness, mut size) = (Value::NIL, Value::NIL, Value::NIL);
    for pair in args.chunks_exact(2).rev() {
        let keyword = pair[0].index_if(7)
            .and_then(|index| index.checked_sub(1))
            .and_then(|slot| symbol_names.get(slot))
            .map(String::as_str);
        match keyword {
            Some(":test") => test = pair[1],
            Some(":weakness") => weakness = pair[1],
            Some(":size") => size = pair[1],
            Some(":rehash-threshold" | ":rehash-size" | ":purecopy") => {}
            _ => {
                return Err(HashFault::Error("Invalid keyword argument", Some(pair[0])));
            }
        }
    }
    Ok((test, weakness, size))
}

impl Vm {
    #[inline]
    pub(super) fn hash_primitive(&mut self, p: Primitive, start: usize, n: usize) -> Hashed<Value> {
        use Primitive::{Gethash, HashTableCount, Puthash, Remhash};
        let stack = &self.mutator.stack;
        match p {
            Gethash if n == 2 => self.hash_get(stack[start + 1], stack[start], Value::NIL),
            Gethash if n == 3 => self.hash_get(stack[start + 1], stack[start], stack[start + 2]),
            Puthash if n == 3 => self.hash_put(stack[start + 2], stack[start], stack[start + 1]),
            Remhash if n == 2 => self.hash_remove(stack[start + 1], stack[start]),
            HashTableCount if n == 1 => {
                Ok(Value::expect_fixnum(self.table(stack[start])?.count()))
            }
            _ => self.hash_other_primitive(p, start, n),
        }
    }
    fn hash_other_primitive(&mut self, p: Primitive, start: usize, n: usize) -> Hashed<Value> {
        use Primitive::{Clrhash, DefineHashTableTest, HashKeyAt, HashNext, HashTableContainsP, HashTableP, HashValueAt, MakeHashTable};
        let (min, max) = p.arity();
        if n < min || max.is_some_and(|max| n > max) {
            return Err(HashFault::Arity(p, n));
        }
        let args = &self.mutator.stack[start..start + n];
        match p {
            MakeHashTable => {
                let options = hash_table_options(&self.symbol_names, args)?;
                self.make_hash_table(options)
            }
            HashTableP => Ok(Value::from_bool(self.table(args[0]).is_ok())),
            HashTableContainsP => Ok(Value::from_bool(self.table_lookup(args[1], args[0], |_, _| ())?.found.is_some())),
            Clrhash => {
                let v = args[0];
                self.table(v)?;
                Self::check_table_writable(v)?;
                self.table_mut(v.payload() - 1).0.clear();
                Ok(v)
            }
            DefineHashTableTest => {
                let (name, functions) = (args[0], [args[1], args[2]]);
                let property = self.intern("hash-table-test");
                let value = self.list_value(&functions);
                self.put_symbol_property(name, property, value)
                    .map_err(HashFault::Internal)?;
                Ok(value)
            }
            HashNext | HashKeyAt | HashValueAt => {
                let index = args[1].integer_value().ok_or_else(|| HashFault::Wrong("integerp", args[1]))?;
                let at = usize::try_from(index.max(0)).unwrap_or(usize::MAX);
                self.table(args[0])?.iterate(p, at)
            }
            _ => self.hash_table_property(p, args[0]),
        }
    }
    fn hash_table_property(&mut self, p: Primitive, value: Value) -> Hashed<Value> {
        use Primitive as Op;
        let table = self.table(value)?;
        match p {
            Op::HashTableSize => Ok(Value::expect_fixnum(table.size())),
            Op::HashTableTest => {
                let name = match table.test {
                    Test::Eq => "eq",
                    Test::Eql => "eql",
                    Test::Equal => "equal",
                    Test::User(name, _) => return Ok(name),
                };
                Ok(self.intern(name))
            }
            Op::HashTableWeakness => Ok(self.intern(table.weakness.name())),
            Op::HashTableRehashSize => Ok(self.allocate_object(data::Object::Float(1.5))),
            Op::HashTableRehashThreshold => Ok(self.allocate_object(data::Object::Float(0.8125))),
            Op::CopyHashTable => {
                let copy = table.clone();
                Ok(self.allocate_object(data::Object::HashTable(Box::new(copy))))
            }
            Op::HashTableKeys | Op::HashTableValues => {
                // subr-x pushes in maphash order, so the result is reversed.
                let items: Vec<_> = table.entries().rev()
                    .map(|(_, k, v)| if p == Op::HashTableKeys { k } else { v })
                    .collect();
                Ok(self.list_value(&items))
            }
            _ => unreachable!("hash primitive dispatch"),
        }
    }
    /// GNU `hash_table_from_plist` (lread.c:3153), for the reader's
    /// `#s(hash-table ...)`. PLIST is everything after `hash-table`. Only
    /// `test`, `weakness`, `purecopy` and `data` are consulted, each by
    /// `plist_get` (first pair wins; a trailing key without a value is
    /// ignored), so older printers' `size`/`rehash-size` are ignored; the
    /// data checks precede `make-hash-table`'s own argument checks.
    pub(crate) fn hash_table_from_plist(&mut self, plist: &[Value]) -> Hashed<Value> {
        let get = |name: Value| {
            plist
                .chunks_exact(2)
                .find(|pair| pair[0] == name)
                .map_or(Value::NIL, |pair| pair[1])
        };
        let mut params = vec![];
        for (key, keyword) in [("test", ":test"), ("weakness", ":weakness"), ("purecopy", ":purecopy")] {
            let value = get(self.intern(key));
            if value != Value::NIL {
                params.push(self.intern(keyword));
                params.push(value);
            }
        }
        let data = get(self.intern("data"));
        if data != Value::NIL && data.tag() != 3 {
            return Err(HashFault::Error("Hash table data is not a list", None));
        }
        // list_length: FOR_EACH_TAIL, then CHECK_LIST_END on the final tail.
        // FOR_EACH_TAIL signals a list that reaches itself (circular_list).
        let mut items = vec![];
        let (mut tail, mut slow) = (data, data);
        while tail.tag() == 3 {
            let (car, cdr) = self.cons_pair(tail).map_err(HashFault::Internal)?;
            items.push(car);
            tail = cdr;
            if items.len() % 2 == 0 {
                slow = self.cons_pair(slow).map_err(HashFault::Internal)?.1;
                if slow == tail && tail.tag() == 3 {
                    return Err(HashFault::Error("circular-list", Some(data)));
                }
            }
        }
        if tail != Value::NIL {
            return Err(HashFault::Wrong("listp", tail));
        }
        if items.len() % 2 == 1 {
            return Err(HashFault::Error("Hash table data length is odd", None));
        }
        params.push(self.intern(":size"));
        params.push(Value::integer(items.len() / 2).map_err(HashFault::Internal)?);
        let options = hash_table_options(&self.symbol_names, &params)?;
        let table = self.make_hash_table(options)?;
        for pair in items.chunks_exact(2) {
            self.hash_put(table, pair[0], pair[1])?;
        }
        Ok(table)
    }
    /// The `(CONDITION . DATA)` a hash fault signals; `Err` carries an
    /// internal fault's text, which has no Lisp condition.
    #[cold]
    pub(crate) fn hash_fault_signal(
        &mut self,
        fault: HashFault,
    ) -> Result<(&'static str, Value, Value)> {
        let (condition, data) = match fault {
            HashFault::Wrong(predicate, value) => {
                ("wrong-type-argument", vec![self.intern(predicate), value])
            }
            HashFault::Arity(p, n) => (
                "wrong-number-of-arguments",
                vec![
                    p.value(),
                    Value::expect_fixnum(n),
                ],
            ),
            HashFault::Error("circular-list", Some(list)) => ("circular-list", vec![list]),
            HashFault::Error(message, datum) => {
                let text = self.allocate_object(data::Object::String(Box::new(
                    data::LispString::new(message),
                )));
                let mut values = vec![text];
                values.extend(datum);
                ("error", values)
            }
            HashFault::Internal(message) => return Err(message),
            HashFault::Stopped => unreachable!("only `equal' called as itself polls"),
        };
        let symbol = self.intern(condition);
        let data = self.list_value(&data);
        Ok((condition, symbol, data))
    }
    /// Match a `define-hash-table-test` pair (TEST HASH) to a native
    /// implementation. Any compatible hash works for `function-equal`.
    fn resolve_hash_test(&mut self, test: Value) -> Hashed<Test> {
        if test == Value::NIL || test == self.intern("eql") { return Ok(Test::Eql); }
        if test == self.intern("eq") { return Ok(Test::Eq); }
        if test == self.intern("equal") { return Ok(Test::Equal); }
        let property = self.intern("hash-table-test");
        let user = self.symbol_property(test, property).unwrap_or(Value::NIL);
        let Some((predicate, tail)) = self.cons_pair_if(user).filter(|(_, tail)| tail.tag_is(3)) else {
            return Err(HashFault::Error("Invalid hash table test", Some(test)));
        };
        if test.tag_is(7) && let Some((hash, _)) = self.cons_pair_if(tail) {
            if predicate == self.intern("function-equal") {
                return Ok(Test::User(test, Native::FunctionEqual));
            }
            let including = (self.intern("equal-including-properties"), self.intern("sxhash-equal-including-properties"));
            if (predicate, hash) == including {
                return Ok(Test::User(test, Native::EqualIncludingProperties));
            }
        }
        Err(HashFault::Error("Romacs VM does not support user-defined hash table tests", Some(test)))
    }
    fn make_hash_table(&mut self, (test, weakness, size): (Value, Value, Value)) -> Hashed<Value> {
        let test = self.resolve_hash_test(test)?;
        let size = if size == Value::NIL {
            0
        } else {
            match size.integer_value() {
                Some(n) if n >= 0 => n,
                _ => return Err(HashFault::Error("Invalid hash table size", Some(size))),
            }
        };
        let weak = if weakness == Value::NIL {
            Weakness::None
        } else if weakness == self.intern("key") {
            Weakness::Key
        } else if weakness == self.intern("value") {
            Weakness::Value
        } else if weakness == self.intern("key-or-value") {
            Weakness::KeyOrValue
        } else if weakness == Value::TRUE || weakness == self.intern("key-and-value") {
            Weakness::KeyAndValue
        } else {
            return Err(HashFault::Error(
                "Invalid hash table weakness",
                Some(weakness),
            ));
        };
        if size >= MAXIMUM_SIZE {
            return Err(HashFault::Error("Hash table too large", None));
        }
        let size = usize::try_from(size).map_err(|_| HashFault::Error("Hash table too large", None))?;
        let table = HashTable::new(test, weak, size);
        Ok(self.allocate_object(data::Object::HashTable(Box::new(table))))
    }
}

impl HashTable {
    fn iterate(&self, p: Primitive, at: usize) -> Hashed<Value> {
        if p == Primitive::HashNext {
            return Ok(self.next_used(at).map_or(Value::NIL, Value::expect_fixnum));
        }
        // Primitive calls never collect, so the slot found by HashNext
        // is still the one the lowered loop reads.
        let (key, value) = self.entry(at)
            .ok_or_else(|| HashFault::Internal("maphash slot vanished".into()))?;
        Ok(if p == Primitive::HashKeyAt { key } else { value })
    }

    /// GNU `print_object`'s `PVEC_HASH_TABLE` arm. The caller prints the
    /// elements with the same quoting, graph labels and escapes as outside
    /// the table. The limit counts entries, not individual keys and values.
    pub(crate) fn printed(
        &self,
        limit: Option<usize>,
        mut element: impl FnMut(Value) -> Result<String>,
    ) -> Result<String> {
        let mut out = "#s(hash-table".to_owned();
        match self.test {
            Test::Eq => out.push_str(" test eq"),
            Test::Equal => out.push_str(" test equal"),
            Test::User(name, _) => {
                out.push_str(" test ");
                out.push_str(&element(name)?);
            }
            Test::Eql => {}
        }
        if self.weakness != Weakness::None {
            out.push_str(" weakness ");
            out.push_str(self.weakness.name());
        }
        if self.count() > 0 {
            out.push_str(" data (");
            let shown = limit.unwrap_or(usize::MAX).min(self.count());
            let mut separator = "";
            for (_, key, value) in self.entries().take(shown) {
                out.push_str(separator);
                out.push_str(&element(key)?);
                out.push(' ');
                out.push_str(&element(value)?);
                separator = " ";
            }
            if shown < self.count() {
                out.push_str(separator);
                out.push_str("...");
            }
            out.push(')');
        }
        out.push(')');
        Ok(out)
    }
}

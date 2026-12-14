//! The content of startup inputs, including the structure they share.
use crate::data::Object;
use crate::{Value, Vm};
use sha2::{Digest as _, Sha256};

impl Vm {
    /// SHA-256 of VALUE's content: the structure and bytes of the conses,
    /// strings with their text properties, vectors, records, bool vectors,
    /// char tables, syntax tables, hash tables (with their test, weakness,
    /// size, free list and each entry's stored hash), closures and cells it
    /// reaches, each once; a later reach names the first by its order. A
    /// stored hash that read a heap index digests as only that fact.
    /// Every object leads with its kind and every variable-length field with
    /// its length, so no two contents share a byte stream. Nothing depends
    /// on an arena index, which a collection moves. An object whose
    /// observable state this cannot read, such as a buffer, a marker or a
    /// process, is an error naming its kind.
    pub(super) fn content_digest(&self, value: Value) -> super::Digest {
        let mut hasher = Sha256::new();
        let mut seen = rustc_hash::FxHashMap::default();
        let mut stack = vec![value];
        while let Some(v) = stack.pop() {
            hasher.update(v.tag().to_le_bytes());
            if matches!(v.tag(), 0 | 3 | 4 | 5) {
                let order = seen.len();
                let first = *seen.entry(v.0).or_insert(order);
                hasher.update([u8::from(first != order)]);
                if first != order {
                    hasher.update(first.to_le_bytes());
                    continue;
                }
            }
            match (v.tag(), self.object_if(v)) {
                (3, _) => {
                    let (car, cdr) = self.cons_pair(v).expect("a cons");
                    stack.extend([cdr, car]);
                }
                (4, _) => {
                    let closure = &self.closures[v.payload()];
                    hasher.update(closure.function.to_le_bytes());
                    hasher.update(closure.captures.len().to_le_bytes());
                    hasher.update(closure.metadata.len().to_le_bytes());
                    stack.push(closure.document);
                    stack.extend(closure.metadata.iter().chain(&closure.captures).rev());
                }
                (5, _) => stack.push(self.read_capture_cell(v.payload())),
                (7, _) if v != Value::UNBOUND => {
                    let slot = v.payload() - 1;
                    let name = &self.symbol_names[slot];
                    framed(&mut hasher, name.as_bytes());
                    let interned = self.names.get(name) == Some(&slot);
                    hasher.update([u8::from(interned)]);
                    if !interned {
                        hasher.update(v.0.to_le_bytes());
                    }
                }
                (_, Some(object)) => self.digest_object(object, &mut hasher, &mut stack)?,
                _ => {
                    hasher.update([b'_']);
                    hasher.update(v.0.to_le_bytes());
                }
            }
        }
        Ok(crate::digest::hex(&hasher.finalize()))
    }

    fn digest_object(&self, object: &Object, hasher: &mut Sha256, stack: &mut Vec<Value>) -> Result<(), &'static str> {
        match object {
            Object::String(text) | Object::RawString(text) => {
                hasher.update([b's', u8::from(text.is_multibyte())]);
                framed(hasher, text.bytes());
                stack.extend(property_runs(&text.properties, &self.store_pool, text.bytes().len(), hasher));
            }
            Object::Bytes(bytes) => {
                hasher.update([b'y']);
                framed(hasher, bytes);
            }
            Object::Float(f) => {
                hasher.update([b'f']);
                hasher.update(f.to_bits().to_le_bytes());
            }
            Object::Bignum(n) => {
                hasher.update([b'n']);
                framed(hasher, &n.to_signed_bytes_le());
            }
            object @ (Object::Vector(items) | Object::Record(items)) => {
                hasher.update([if matches!(object, Object::Record(_)) { b'r' } else { b'v' }]);
                hasher.update(items.len().to_le_bytes());
                stack.extend(items.iter().rev());
            }
            Object::BoolVector(bits) => {
                hasher.update([b'b']);
                framed(hasher, bits.printed().as_bytes());
            }
            Object::CharTable(table) => {
                hasher.update([b'c']);
                stack.extend(char_table_content(table, hasher)?);
            }
            Object::SyntaxTable(entries) => {
                hasher.update([b't']);
                hasher.update(entries.len().to_le_bytes());
                for (&at, &class) in entries {
                    hasher.update(at.to_le_bytes());
                    hasher.update([class as u8]);
                }
            }
            Object::HashTable(table) => hash_table_content(table, hasher, stack),
            other => return Err(object_kind(other)),
        }
        Ok(())
    }
}

fn hash_table_content(table: &crate::hash::HashTable, hasher: &mut Sha256, stack: &mut Vec<Value>) {
    hasher.update([b'h', table.test.code(), table.weakness as u8]);
    if let crate::hash::Test::User(name, _) = table.test { hasher.update(name.0.to_le_bytes()); }
    hasher.update(table.size().to_le_bytes());
    hasher.update(table.count().to_le_bytes());
    hasher.update(std::mem::size_of_val(table.free_slots()).to_le_bytes());
    for slot in table.free_slots() {
        hasher.update(slot.to_le_bytes());
    }
    for (slot, key, value) in table.entries() {
        match table.content_hash(slot) {
            Some(hash) => {
                hasher.update([b'k']);
                hasher.update(hash.to_le_bytes());
            }
            None => hasher.update([b'i']),
        }
        stack.extend([value, key]);
    }
}

/// BYTES into HASHER, after their length.
fn framed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update(bytes.len().to_le_bytes());
    hasher.update(bytes);
}

/// TEXT's property runs as Lisp sees them, their count and each run's
/// bounds into HASHER: the property keys' symbols and the values, for the
/// caller to digest.
fn property_runs(
    properties: &crate::data::StringProperties,
    pool: &crate::store_val::StorePool,
    len: usize,
    hasher: &mut Sha256,
) -> Vec<Value> {
    let runs: Vec<_> = if properties.is_empty() {
        Vec::new()
    } else {
        properties.runs().iter(0..len).collect()
    };
    hasher.update(runs.len().to_le_bytes());
    let mut values = Vec::new();
    for (range, set) in runs {
        hasher.update(range.start.to_le_bytes());
        hasher.update(range.end.to_le_bytes());
        hasher.update(set.props().len().to_le_bytes());
        for p in set.props() {
            values.extend([crate::store_val::key_from_store(p.key).symbol(), pool.resolve(&p.value)]);
        }
    }
    values.reverse();
    values
}

/// TABLE's mapping, as `aref` reads it, ASCII slot included: the count of
/// extras and each run of characters that share a value, into HASHER; the
/// purpose, default, parent, extras and run values, for the caller to
/// digest.
fn char_table_content(table: &crate::char_table::CharTable, hasher: &mut Sha256) -> Result<Vec<Value>, &'static str> {
    let mut values = vec![table.purpose(), table.default(), table.parent()];
    hasher.update(table.extras().len().to_le_bytes());
    values.extend(table.extras());
    let span = |at| table.span(at).map_err(|_| "char-table");
    let (mut from, (mut value, _, mut to)) = (0_usize, span(0)?);
    while to + 1 < crate::char_table::CharTable::LEN {
        let (next, start, end) = span(to + 1)?;
        if next != value {
            hasher.update(from.to_le_bytes());
            hasher.update(to.to_le_bytes());
            values.push(value);
            (from, value) = (start, next);
        }
        to = end;
    }
    hasher.update(from.to_le_bytes());
    hasher.update(to.to_le_bytes());
    values.push(value);
    values.reverse();
    Ok(values)
}

/// The kind of an object whose content `content_digest` cannot read.
fn object_kind(object: &Object) -> &'static str {
    match object {
        Object::Window(_) => "window",
        Object::Frame(_) => "frame",
        Object::Terminal(_) => "terminal",
        Object::WindowConfiguration(_) => "window-configuration",
        Object::Sqlite(_) => "sqlite",
        Object::Treesit(_) => "treesit",
        Object::Process(_) => "process",
        Object::SubCharTable(_) => "sub-char-table",
        Object::Buffer(_) => "buffer",
        Object::Marker(_) => "marker",
        Object::Overlay(_) => "overlay",
        Object::ByteBuffer(_) => "byte buffer",
        Object::Obarray(_) => "obarray",
        _ => "object",
    }
}

#[test]
fn startup_digest_keeps_the_order_and_sharing_of_a_world_input() {
    let mut vm = Vm::new();
    let pair = vm.alloc_cons(Value::integer(-1).unwrap(), Value::integer(2).unwrap());
    let root = vm.allocate_object(Object::Vector(vec![pair, pair]));
    assert_eq!(vm.content_digest(root).unwrap(),
               "33b023a51f4b363d5bff028de76cd7c6e4e1efe077f8fbd285da02758d2bf2dd");
}

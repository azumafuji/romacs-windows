//! Hash keys and the shared view of Lisp values used by `equal` and `sxhash`.
use super::{Native, Test};
use crate::{Closure, Value, Vm, data};

/// GNU `sxhash_combine`.
fn combine(x: u64, y: u64) -> u64 {
    (x << 4).wrapping_add(x >> 60).wrapping_add(y)
}
const HASH_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

#[inline]
fn fold_hash_bytes(bytes: &[u8], hash: u64) -> u64 {
    bytes.iter().fold(hash, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Only a standalone Lisp hash supplies a stop probe. Table hashing and
/// rehashing always finish, and use the same byte fold.
fn hash_bytes<const POLL: bool>(bytes: &[u8], vm: &Vm) -> Option<u64> {
    use crate::quit::KERNEL_CHUNK;
    if !POLL || bytes.len() <= KERNEL_CHUNK {
        return Some(fold_hash_bytes(bytes, HASH_OFFSET));
    }
    let mut hash = HASH_OFFSET;
    for (index, chunk) in bytes.chunks(KERNEL_CHUNK).enumerate() {
        if index != 0 && vm.own_stop_due() { return None; }
        hash = fold_hash_bytes(chunk, hash);
    }
    Some(hash)
}
const SXHASH_MAX_DEPTH: usize = 3;
const SXHASH_MAX_LEN: usize = 7;

/// Comparison view of a Lisp object for GNU `internal_equal` and `sxhash`.
pub(super) enum Shape<'a> {
    Atom,
    Cons,
    Float(u64),
    Bignum(&'a data::Bignum),
    Text { bytes: &'a [u8], chars: usize },
    Vector(&'a [Value]),
    BoolVector(&'a data::BoolVector),
    Record(&'a [Value]),
    Closure(&'a Closure),
    Marker(Value, Option<u32>),
    Overlay(Value, Option<(u32, u32)>, &'a [(Value, Value)]),
    /// A tree-sitter node: the tree and node `ts_node_eq` compares.
    TreesitNode((usize, usize)),
    CharTable(&'a crate::char_table::CharTable),
    /// A symbol with position: its bare symbol and position.
    Positioned(Value, Value),
    Opaque,
}

impl Vm {
    fn moving_reference(v: Value) -> bool {
        !Self::image_value(v) && (matches!(v.tag(), 3..=5) || v.tag() == 0 && v != Value::NIL)
    }
    fn anchor_byte(&self, buffer: Value, anchor: romacs_store::AnchorId) -> Option<u32> {
        u32::try_from(self.marker_anchors(buffer).ok()?.resolve(anchor)?).ok()
    }
    pub(super) fn shape(&self, v: Value) -> Shape<'_> {
        match v.tag() {
            3 => Shape::Cons,
            4 => match self.closures.get(v.payload()) {
                Some(closure) => Shape::Closure(closure),
                None => Shape::Opaque,
            },
            0 if v == Value::NIL => Shape::Atom,
            0 => match self.object_if(v) {
                Some(data::Object::Float(f)) => Shape::Float(f.to_bits()),
                Some(data::Object::Bignum(n)) => Shape::Bignum(n),
                Some(data::Object::String(s) | data::Object::RawString(s)) => Shape::Text {
                    bytes: s.bytes(),
                    chars: s.len(),
                },
                Some(data::Object::Bytes(b)) => Shape::Text {
                    bytes: b,
                    chars: b.len(),
                },
                Some(data::Object::Vector(a)) => Shape::Vector(a),
                Some(data::Object::BoolVector(a)) => Shape::BoolVector(a),
                Some(data::Object::Record(a)) => Shape::Record(a),
                Some(data::Object::CharTable(t)) => Shape::CharTable(t),
                Some(data::Object::SymbolWithPos(symbol, pos)) => Shape::Positioned(*symbol, *pos),
                Some(data::Object::Marker(m)) => Shape::Marker(
                    m.buffer,
                    m.anchor.and_then(|a| self.anchor_byte(m.buffer, a)),
                ),
                Some(data::Object::Overlay(o)) => Shape::Overlay(
                    o.buffer,
                    o.id.and_then(|id| {
                        let r = self.overlay_store(o.buffer)?.store().overlays().range(id)?;
                        Some((u32::try_from(r.start).ok()?, u32::try_from(r.end).ok()?))
                    }),
                    &o.properties,
                ),
                Some(data::Object::Treesit(t)) => match &**t {
                    crate::treesit::Object::Node(n) => Shape::TreesitNode(n.node.identity()),
                    _ => Shape::Opaque,
                },
                _ => Shape::Opaque,
            },
            _ => Shape::Atom,
        }
    }
    /// Public hashes cannot expose the arena indices repaired by table rehashing.
    pub(crate) fn public_sxhash<const POLL: bool>(&self, v: Value) -> Option<u64> {
        self.sxhash_mode::<POLL>(v, 0, &mut false, true)
    }

    fn sxhash_mode<const POLL: bool>(&self, v: Value, depth: usize, moving: &mut bool, public: bool) -> Option<u64> {
        if depth > SXHASH_MAX_DEPTH { return Some(0); }
        Some(match self.shape(v) {
            Shape::Atom if public && Self::moving_reference(v) => v.tag(),
            Shape::Atom => v.0,
            Shape::Float(bits) => bits,
            Shape::Bignum(n) => hash_bytes::<POLL>(&n.to_signed_bytes_le(), self)?,
            Shape::Text { bytes, .. } => hash_bytes::<POLL>(bytes, self)?,
            Shape::BoolVector(bits) => combine(bits.len as u64, hash_bytes::<POLL>(&bits.bytes, self)?),
            Shape::Cons => self.sxhash_cons::<POLL>(v, depth, moving, public)?,
            Shape::Vector(items) | Shape::Record(items) => items.iter().take(SXHASH_MAX_LEN)
                .try_fold(items.len() as u64, |h, &x| {
                    Some(combine(h, self.sxhash_mode::<POLL>(x, depth + 1, moving, public)?))
                })?,
            // What every two `equal' closures share: the number of bindings
            // in a kept environment, or the number of captures.
            Shape::Closure(closure) => match closure.metadata.get(2) {
                Some(&env) => crate::closure_key::environment_values(self, env).map_or(0, |values| values.len()) as u64,
                None => closure.captures.len() as u64,
            },
            Shape::Marker(buffer, at) => {
                *moving |= Self::moving_reference(buffer);
                combine(if public { 0 } else { buffer.0 }, at.map_or(0, u64::from))
            }
            Shape::Overlay(_, range, _) => {
                let (a, b) = range.unwrap_or((0, 0));
                combine(u64::from(a), u64::from(b))
            }
            // Coherent with `equal' (VM2-TREESIT-HASH): GNU hashes the
            // node object's address, so `equal' nodes differ there.
            Shape::TreesitNode((tree, id)) => combine(tree as u64, id as u64),
            // What every two `equal' tables share without a walk of their
            // characters: purpose, default and how many extra slots.
            Shape::CharTable(t) => combine(
                combine(self.sxhash_mode::<POLL>(t.purpose(), depth + 1, moving, public)?,
                        self.sxhash_mode::<POLL>(t.default(), depth + 1, moving, public)?),
                t.extras().len() as u64),
            // Its symbol's, coherent with `equal' with the flag on or off.
            Shape::Positioned(symbol, _) => self.sxhash_mode::<POLL>(symbol, depth, moving, public)?,
            Shape::Opaque => {
                *moving |= Self::moving_reference(v);
                if public { 0 } else { v.0 }
            }
        })
    }

    fn sxhash_cons<const POLL: bool>(&self, mut tail: Value, depth: usize, moving: &mut bool, public: bool) -> Option<u64> {
        let mut hash = 0;
        if depth < SXHASH_MAX_DEPTH {
            for _ in 0..SXHASH_MAX_LEN {
                let Ok((car, cdr)) = self.cons_pair(tail) else { break };
                hash = combine(hash, self.sxhash_mode::<POLL>(car, depth + 1, moving, public)?);
                tail = cdr;
            }
        }
        if tail != Value::NIL {
            hash = combine(hash, self.sxhash_mode::<POLL>(tail, depth + 1, moving, public)?);
        }
        Some(hash)
    }

    /// The table's hash function: (hash, depends on a moving heap index).
    pub(super) fn hash_key(&self, test: Test, key: Value) -> (u64, bool) {
        let identity = || Self::identity_hash(self.sympos_bare(key));
        match test {
            Test::Eq => identity(),
            Test::Eql => match self.object_if(key) {
                Some(data::Object::Float(f)) => (f.to_bits(), false),
                Some(data::Object::Bignum(n)) => (fold_hash_bytes(&n.to_signed_bytes_le(), HASH_OFFSET), false),
                _ => identity(),
            },
            Test::Equal | Test::User(_, Native::EqualIncludingProperties) => {
                let mut moving = false;
                let hash = self.sxhash_mode::<false>(key, 0, &mut moving, false).unwrap_or_else(|| unreachable!());
                (hash, moving)
            }
            Test::User(_, Native::FunctionEqual) => match crate::profiler::code_identity(&self.closures, key) {
                // A closure's compiled function is a stable index.
                Some(crate::profiler::Identity::Code(function)) => (combine(function as u64, 4), false),
                // An explicit closure's body can move while the closure
                // does not, which `forward' would not notice: one bucket.
                Some(crate::profiler::Identity::Body(_)) => (combine(0, 5), false),
                _ => identity(),
            },
        }
    }
    /// An `eq` hash: KEY's own bits, and whether a compaction can move it.
    pub(super) fn identity_hash(key: Value) -> (u64, bool) {
        (key.0, Self::moving_reference(key))
    }
}

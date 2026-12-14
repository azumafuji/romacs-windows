//! GNU `internal_equal` on Lisp values. One walk carries cycle detection
//! and polling through recursive comparisons and iterative list tails.
use super::{HashFault, Hashed, Native, Test, keys::Shape, walk::{Walk, WALK_CHUNK}};
use crate::{Closure, Result, Value, Vm, char_table::CharTable, data};

impl Walk {
    fn seen_pair(&mut self, a: Value, b: Value) -> bool {
        let pairs = self.seen.get_or_insert_default().entry(a.0).or_default();
        if pairs.contains(&b.0) { return true; }
        pairs.push(b.0);
        false
    }
}

impl Vm {
    /// Whether closures of functions F and G are of one lambda for `equal`:
    /// the same compiled function, or two whose source keys agree
    /// (`closure_key`), as GNU's `equal` compares closures slot by slot.
    fn same_lambda(&self, f: usize, g: usize) -> bool {
        f == g || matches!((self.functions.get(f).and_then(|f| f.key), self.functions.get(g).and_then(|g| g.key)), (Some(a), Some(b)) if a == b)
    }
    /// A closure's capture as `equal` reads it: the value a cell holds.
    fn captured(&self, capture: Value) -> Value {
        capture.index_if(5).map_or(capture, |cell| self.read_capture_cell(cell))
    }
    /// Whether two closure environments (GNU's alist of `(NAME . VALUE)`
    /// bindings, bare special declarations and `t`) have the same entries in
    /// order, a binding by its name alone.
    fn same_environment_shape(&self, mut a: Value, mut b: Value) -> bool {
        loop {
            match (self.cons_pair(a), self.cons_pair(b)) {
                (Ok((x, rest_a)), Ok((y, rest_b))) => {
                    let binding = |v: Value| self.cons_pair(v).map_or((false, v), |(name, _)| (true, name));
                    if binding(x) != binding(y) { return false; }
                    (a, b) = (rest_a, rest_b);
                }
                (Err(_), Err(_)) => return a == b,
                _ => return false,
            }
        }
    }

    /// GNU `Feql`: floats by bit pattern, so 0.0 and -0.0 differ and NaNs
    /// with identical bits match.
    pub(crate) fn eql(&self, a: Value, b: Value) -> bool {
        if self.lisp_eq(a, b) { return true; }
        match (self.shape(a), self.shape(b)) {
            (Shape::Float(x), Shape::Float(y)) => x == y,
            (Shape::Bignum(x), Shape::Bignum(y)) => x == y,
            _ => false,
        }
    }
    pub(super) fn keys_match(&self, test: Test, a: Value, b: Value) -> Hashed<bool> {
        Ok(match test {
            Test::Eq => self.lisp_eq(a, b),
            Test::Eql => self.eql(a, b),
            Test::Equal => self.equal(a, b)?,
            Test::User(_, Native::FunctionEqual) => self.function_equal(a, b),
            Test::User(_, Native::EqualIncludingProperties) => self.equal_including_properties(a, b)?,
        })
    }
    /// GNU `internal_equal` (plain `equal`): cycle-aware and depth-limited.
    pub(crate) fn equal(&self, a: Value, b: Value) -> Hashed<bool> {
        self.equal_at(a, b, 0, &mut Walk::default(), false)
    }
    /// `equal` for a primitive whose faults travel as text
    /// (`primitive_condition`).
    pub(crate) fn equal_text(&self, a: Value, b: Value) -> Result<bool> {
        self.equal(a, b).map_err(|fault| match fault {
            HashFault::Error(message, _) => message.to_owned(),
            HashFault::Internal(text) => text,
            _ => "equal failed".to_owned(),
        })
    }
    /// `equal` called as itself, at its engine site: the walk polled
    /// (`Walk::polled`), UNBOUND on a fault or a stop, which the primitive's
    /// full call raises or polls (`equal_primitive`).
    #[inline(never)]
    pub(crate) fn equal_site_kernel(&self, a: Value, b: Value) -> Value {
        match self.equal_at(a, b, 0, &mut Walk::polled(), false) {
            Ok(true) => Value::TRUE,
            Ok(false) => Value::NIL,
            Err(_) => Value::UNBOUND,
        }
    }
    /// `equal` called as itself, inside the scope its call target grants:
    /// the walk polled; stopped, the poll quits (`native_poll_text`), or,
    /// with nothing to quit for after all, the walk runs again unpolled.
    /// Nothing is made, so a stop anywhere is consistent.
    pub(crate) fn equal_primitive(&mut self, a: Value, b: Value) -> Result<bool> {
        match self.equal_at(a, b, 0, &mut Walk::polled(), false) {
            Err(HashFault::Stopped) => {
                self.native_poll_text()?;
                self.equal_text(a, b)
            }
            Ok(equal) => Ok(equal),
            Err(_) => self.equal_text(a, b),
        }
    }
    /// `equal` for a kernel: UNBOUND on a fault, which the primitive raises.
    #[inline(never)]
    pub(crate) fn equal_kernel(&self, a: Value, b: Value) -> Value {
        match self.equal(a, b) {
            Ok(true) => Value::TRUE,
            Ok(false) => Value::NIL,
            Err(_) => Value::UNBOUND,
        }
    }
    /// `internal_equal` with `EQUAL_INCLUDING_PROPERTIES`: strings must also
    /// carry equal text properties at every position.
    pub(crate) fn equal_including_properties(&self, a: Value, b: Value) -> Hashed<bool> {
        self.equal_at(a, b, 0, &mut Walk::default(), true)
    }
    /// fns.c `internal_equal`'s guard past depth 10: whether A and B, a
    /// container pair, are already being compared, which makes them equal
    /// so far; recorded if not. Past depth 200, an error.
    fn equal_pair_seen(&self, a: Value, b: Value, depth: usize, walk: &mut Walk) -> Hashed<bool> {
        if depth > 200 {
            return Err(HashFault::Error("Stack overflow in equal", None));
        }
        let container = matches!(self.shape(a), Shape::Cons | Shape::Vector(_) | Shape::Record(_) | Shape::Closure(..)
            | Shape::Marker(..) | Shape::Overlay(..) | Shape::Opaque);
        if !container {
            return Ok(false);
        }
        Ok(walk.seen_pair(a, b))
    }

    fn equal_at(
        &self,
        mut a: Value,
        mut b: Value,
        mut depth: usize,
        walk: &mut Walk,
        props: bool,
    ) -> Hashed<bool> {
        loop {
            if depth > 10 && self.equal_pair_seen(a, b, depth, walk)? { return Ok(true); }
            if a == b { return Ok(true); }
            // Only conses, closures and heap objects compare by content.
            match (a.tag(), b.tag()) {
                (3, 3) => {
                    let (tail, other, verdict) = self.equal_spine(a, b, depth, walk, false, props)?;
                    if let Some(verdict) = verdict { return Ok(verdict); }
                    (a, b) = (tail, other);
                    depth += 1;
                }
                (0, 0) if a != Value::NIL && b != Value::NIL => break,
                (4, 4) => break,
                _ => return Ok(self.lisp_eq(a, b)),
            }
        }
        if let (Some(data::Object::String(x) | data::Object::RawString(x)), Some(data::Object::String(y) | data::Object::RawString(y)))
            = (self.object_if(a), self.object_if(b))
        {
            return Ok(x.len() == y.len() && x.bytes() == y.bytes() && (!props || self.string_intervals_equal(a, b, x.len())?));
        }
        Ok(match (self.shape(a), self.shape(b)) {
            (Shape::Float(x), Shape::Float(y)) => x == y,
            (Shape::Bignum(x), Shape::Bignum(y)) => x == y,
            (Shape::BoolVector(x), Shape::BoolVector(y)) => x == y,
            // fns.c: symbol and position with the flag off, the symbol alone with it on.
            (Shape::Positioned(sym, at), Shape::Positioned(other, there)) => sym == other && (at == there || self.symbols_with_pos_enabled()),
            (Shape::Text { bytes: x, chars: left }, Shape::Text { bytes: y, chars: right }) => {
                left == right && x == y && (!props || self.string_intervals_equal(a, b, left)?)
            }
            (Shape::Vector(x), Shape::Vector(y))
            | (Shape::Record(x), Shape::Record(y)) => self.equal_items(x, y, depth, walk, props)?,
            (Shape::Closure(x), Shape::Closure(y)) => self.equal_closures(x, y, depth, walk, props)?,
            (Shape::Marker(x, at), Shape::Marker(y, there)) => x == y && (x == Value::NIL || at == there),
            (Shape::TreesitNode(x), Shape::TreesitNode(y)) => x == y,
            (Shape::CharTable(x), Shape::CharTable(y)) => self.char_tables_equal((a, x), (b, y), depth, walk, props)?,
            (Shape::Overlay(x, range, left), Shape::Overlay(y, other, right)) => {
                x == y && range == other && self.equal_overlay_properties(left, right, depth, walk, props)?
            }
            _ => false,
        })
    }

    fn equal_overlay_properties(&self, left: &[(Value, Value)], right: &[(Value, Value)], depth: usize, walk: &mut Walk, props: bool) -> Hashed<bool> {
        if left.len() != right.len() { return Ok(false); }
        for (&(key, value), &(other_key, other_value)) in left.iter().zip(right) {
            if !self.equal_at(key, other_key, depth + 1, walk, props)?
                || !self.equal_at(value, other_value, depth + 1, walk, props)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// GNU compares the slots as they stand now. A caller may have changed
    /// the body, interactive modes or an environment binding. Slot 2 supplies
    /// the environment shape here and its values in `equal_closures`.
    fn same_closure_body(&self, left: &Closure, right: &Closure, depth: usize, walk: &mut Walk, props: bool) -> Hashed<bool> {
        match (left.metadata.is_empty(), right.metadata.is_empty()) {
            (true, true) => Ok(self.same_lambda(left.function, right.function)),
            (false, true) => Ok(self.matches_compiled_closure(left, right)),
            (true, false) => Ok(self.matches_compiled_closure(right, left)),
            (false, false) => {
                if left.metadata.len() != right.metadata.len() { return Ok(false); }
                for (i, (&a, &b)) in left.metadata.iter().zip(&right.metadata).enumerate() {
                    let same = if i == 2 { self.same_environment_shape(a, b) } else { self.equal_at(a, b, depth + 1, walk, props)? };
                    if !same { return Ok(false); }
                }
                Ok(true)
            }
        }
    }

    /// A compiled closure exposes no body. Compare its source key against
    /// the kept slots, and its captures against GNU's environment marker:
    /// `(t)` when it captures nothing, only the captured bindings otherwise.
    fn matches_compiled_closure(&self, kept: &Closure, compiled: &Closure) -> bool {
        let Some(key) = self.functions.get(compiled.function).and_then(|function| function.key) else { return false };
        if crate::closure_key::of_slots(self, &kept.metadata) != Some(key) { return false; }
        let env = kept.metadata[2];
        let marked = self.list_values(env).is_ok_and(|values| values.contains(&Value::TRUE));
        env == Value::NIL || marked == compiled.captures.is_empty()
    }

    /// A closure's docstring is a slot of its own. Read bindings from
    /// the current environment when retained, otherwise from capture cells.
    fn equal_closures(&self, left: &Closure, right: &Closure, depth: usize, walk: &mut Walk, props: bool) -> Hashed<bool> {
        if !self.same_closure_body(left, right, depth, walk, props)? { return Ok(false); }
        let document = |closure: &Closure| closure.metadata.get(4).copied().unwrap_or(closure.document);
        if !self.equal_at(document(left), document(right), depth + 1, walk, props)? { return Ok(false); }
        let bindings = |closure: &Closure| match closure.metadata.get(2) {
            Some(&env) => crate::closure_key::environment_values(self, env),
            None => Some(closure.captures.iter().map(|&capture| self.captured(capture)).collect()),
        };
        let (Some(left), Some(right)) = (bindings(left), bindings(right)) else { return Ok(false) };
        if left.len() != right.len() { return Ok(false); }
        for (&a, &b) in left.iter().zip(&right) {
            if !self.equal_at(a, b, depth + 1, walk, props)? { return Ok(false); }
        }
        Ok(true)
    }

    /// fns.c `internal_equal` over two char-tables, by what they hold: the
    /// same purpose, default, parent and extra slots, and `equal` values
    /// for every character, read a run of equal slots at a time, a
    /// compressed Unicode property block decoded. GNU compares their
    /// sub-char-table layout too (VM2-CHAR-TABLE-EQUAL). A pair met again
    /// inside itself is taken as equal from the first, as GNU takes every
    /// pair past its depth limit, so a table that holds itself is no
    /// exponential walk.
    fn char_tables_equal(
        &self,
        (a, left): (Value, &CharTable),
        (b, right): (Value, &CharTable),
        depth: usize,
        walk: &mut Walk,
        props: bool,
    ) -> Hashed<bool> {
        if walk.seen_pair(a, b) { return Ok(true); }
        let mut same = |x, y| self.equal_at(x, y, depth + 1, walk, props);
        if !same(left.purpose(), right.purpose())? || !same(left.default(), right.default())?
            || !same(left.parent(), right.parent())? || left.extras().len() != right.extras().len() {
            return Ok(false);
        }
        for (&x, &y) in left.extras().iter().zip(right.extras()) {
            if !same(x, y)? { return Ok(false); }
        }
        let mut at = 0usize;
        while at <= crate::lstring::MAX_CHAR as usize {
            let (x, _, end_left) = left.span(at).map_err(HashFault::Internal)?;
            let (y, _, end_right) = right.span(at).map_err(HashFault::Internal)?;
            let end = end_left.min(end_right);
            match (self.property_block(left, x)?, self.property_block(right, y)?) {
                (None, None) => if !same(x, y)? { return Ok(false); },
                (first, second) => for code in at..=end {
                    let one = |values: Option<&[Value]>, plain| values.map_or(plain, |values| values[code % 128]);
                    if !same(one(first.as_deref(), x), one(second.as_deref(), y))? { return Ok(false); }
                },
            }
            at = end + 1;
        }
        Ok(true)
    }

    /// A compressed block's 128 values, its nil ones the default
    /// (`char_table_own`'s decoding), or None for a plain value.
    fn property_block(&self, table: &CharTable, value: Value) -> Hashed<Option<Vec<Value>>> {
        if !self.is_uniprop_table(table) { return Ok(None); }
        let Some(codes) = self.uniprop_compressed(value) else { return Ok(None) };
        let mut values = crate::char_table::uniprop_block(&codes).map_err(HashFault::Internal)?;
        for value in &mut values {
            if *value == Value::NIL { *value = table.default(); }
        }
        Ok(Some(values))
    }

    /// `compare_string_intervals`: the same properties, with `equal` values,
    /// over every run of either string (the texts are already equal).
    fn string_intervals_equal(&self, a: Value, b: Value, len: usize) -> Hashed<bool> {
        let internal = |_: crate::prim::Fault| HashFault::Internal("text property runs".into());
        let mut starts = self.property_run_starts(a).map_err(internal)?;
        starts.extend(self.property_run_starts(b).map_err(internal)?);
        starts.sort_unstable();
        starts.dedup();
        for start in starts {
            let at = usize::try_from(start).map_err(|_| HashFault::Internal("text property runs".into()))?;
            if at >= len { break; }
            let x = self.annotation_raw(a, at).map_err(HashFault::Internal)?;
            let y = self.annotation_raw(b, at).map_err(HashFault::Internal)?;
            if x.len() != y.len() { return Ok(false); }
            for (key, value) in &x {
                let Some((_, other)) = y.iter().find(|(k, _)| k == key) else { return Ok(false) };
                if !self.equal(*value, *other)? { return Ok(false); }
            }
        }
        Ok(true)
    }
    fn equal_items(
        &self,
        x: &[Value],
        y: &[Value],
        depth: usize,
        walk: &mut Walk,
        props: bool,
    ) -> Hashed<bool> {
        if x.len() != y.len() {
            return Ok(false);
        }
        // A chunk at a time, a polled walk asked between.
        for (x, y) in x.chunks(WALK_CHUNK).zip(y.chunks(WALK_CHUNK)) {
            for (&x, &y) in x.iter().zip(y) {
                if !self.equal_at(x, y, depth + 1, walk, props)? {
                    return Ok(false);
                }
            }
            if walk.stopped(x.len(), self) { return Err(HashFault::Stopped); }
        }
        Ok(true)
    }
    /// GNU's `FOR_EACH_TAIL` walk of two lists. Returns the final non-cons
    /// tails to compare, or a verdict. `b_circular` is the
    /// `internal_equal_cycle` mode: a cycle in `a` then proves equality.
    fn equal_spine(
        &self,
        mut a: Value,
        mut b: Value,
        depth: usize,
        walk: &mut Walk,
        b_circular: bool,
        props: bool,
    ) -> Hashed<(Value, Value, Option<bool>)> {
        // GNU `FOR_EACH_TAIL_STEP_CYCLEP`: the tortoise starts at the head and
        // only advances at power-of-two steps that are multiples of 4096.
        let mut tortoise = a;
        let mut steps = 0usize;
        while a.tag() == 3 {
            if b.tag() != 3 {
                return Ok((a, b, Some(false)));
            }
            let (x, a_next) = self.cons_pair(a).map_err(HashFault::Internal)?;
            let (y, b_next) = self.cons_pair(b).map_err(HashFault::Internal)?;
            if !self.equal_at(x, y, depth + 1, walk, props)? {
                return Ok((a, b, Some(false)));
            }
            b = b_next;
            if a_next == b {
                return Ok((a, b, Some(true)));
            }
            a = a_next;
            if a == tortoise {
                // Cycle in `a`: GNU `internal_equal_cycle` walks `b` instead.
                let verdict = if b_circular {
                    true
                } else {
                    b.tag() == 3 && self.equal_spine(b, a, depth, walk, true, props)?.2 == Some(true)
                };
                return Ok((a, b, Some(verdict)));
            }
            steps += 1;
            // The tortoise's own count paces a polled walk's asks.
            if steps.is_multiple_of(WALK_CHUNK) {
                if steps.is_power_of_two() { tortoise = a; }
                if walk.stopped(WALK_CHUNK, self) { return Err(HashFault::Stopped); }
            }
        }
        if walk.spine_ended(steps, self) { return Err(HashFault::Stopped); }
        if b_circular {
            return Ok((a, b, Some(false)));
        }
        Ok((a, b, None))
    }
}

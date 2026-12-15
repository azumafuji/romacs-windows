//! Verify mode's reference marker (design note gc-smooth.md 4.7): a second,
//! plain account of what a collection must keep, sharing no tracing code with
//! the marker (gc.rs, `gc_mark.rs`). Its roots are read again from the VM's
//! fields, and its walk is one worklist over strong edges: an object's children
//! come from its own `visit_values`, the visitor a moving collection rewrites
//! through, which moving stress proves apart from either marker.
//!
//! It does not follow a weak table's entries or those of `lambda_lists`
//! (ephemerons too), the finalizers a collection dooms, symbols only their
//! own obarray holds unless reached, nor the symbols code names: what it
//! reaches is a floor of what must live, and the mark must have reached all
//! of it. A miss is a reachable entry the sweep would free.
//! An undo list it walks as the collection has left it (`Vm::undo_round`),
//! whole: all that is still on the list is what the mark had to keep.
//!
//! What it cannot see: an omission in what it shares with the marker, each
//! kind's `visit_values` and the accessors of root sources
//! (`source_code_roots`, `Charsets::trace`, `Forwarded::visit_values`,
//! `Op::visit_values`), whose own guard is moving stress, which rewrites
//! through them; and a field that holds Values but is in no root list at all,
//! this one, the marker's or a compaction's.
use super::{Function, HashSet, Op, Value, VariableRedirect, Vm, char_table, data::Object, hash, slots::Slots, store_val::StorePool};

/// What the reference walk reached, by table, function, region and the
/// symbols of obarrays of their own.
struct Reached {
    tables: [Vec<bool>; 4],
    functions: Vec<bool>,
    regions: Vec<bool>,
    symbols: HashSet<usize>,
}

#[derive(Default)]
struct Pending {
    values: Vec<Value>,
    code: Vec<usize>,
    /// Character table nodes shared by cursors and heap entries.
    native: HashSet<usize>,
}

const TABLES: [(&str, u64); 4] = [("conses", 3), ("closures", 4), ("cells", 5), ("objects", 0)];

fn first(seen: &mut [bool], i: usize) -> bool {
    seen.get_mut(i).is_some_and(|bit| !std::mem::replace(bit, true))
}

fn check_marks(kind: &str, reached: &[bool], marked: impl Iterator<Item = bool>) {
    if let Some(id) = first_miss(reached, marked.map(|m| !m)) {
        panic!("the reference marker reached {kind} {id}, which the mark did not");
    }
}

fn first_miss(reached: &[bool], unmarked: impl Iterator<Item = bool>) -> Option<usize> {
    reached.iter().zip(unmarked).position(|(&r, m)| r && m)
}

impl Vm {
    /// Each reachable entry must have survived the full mark.
    pub(super) fn check_reachable(&mut self, roots: &[Value], code: &[bool], regions: &[bool], symbols: &HashSet<usize>) {
        let mut values = self.initial_roots(roots);
        for (node, buffer) in self.buffer_order.linked() {
            assert!(self.buffer_state(buffer).is_ok_and(|s| s.live), "the buffer order holds {buffer:?}, which is not a live buffer");
            assert_eq!(self.order_node(buffer), Some(node), "buffer {buffer:?} does not know its node in the order");
            values.push(buffer);
        }
        let reached = self.reference_walk(values);
        check_marks("conses entry", &reached.tables[0], self.conses.marks());
        check_marks("closures entry", &reached.tables[1], self.closures.marks());
        check_marks("cells entry", &reached.tables[2], self.cells.marks());
        check_marks("objects entry", &reached.tables[3], self.objects.marks());
        check_marks("function", &reached.functions, code.iter().copied());
        check_marks("region", &reached.regions, regions.iter().copied());
        if let Some(slot) = reached.symbols.iter().find(|slot| !symbols.contains(slot)) {
            panic!("the reference marker reached obarray symbol {slot}, which the mark did not");
        }
    }

    /// A minor may leave old entries unmarked. A reachable young entry
    /// it missed would be freed while another value still names it.
    pub(super) fn check_minor(&mut self, roots: &[Value], regions: &[bool]) {
        let mut values = self.initial_roots(roots);
        values.extend(self.buffer_order.iter());
        let reached = self.reference_walk(values);
        // A young region the minor did not reach is freed: none may be reachable.
        if let Some(&id) = self.regions.young().iter().find(|&&id| reached.regions[id] && !regions[id]) {
            panic!("the minor missed young region {id}, which the reference walk reached");
        }
        let missed = [
            first_miss(&reached.tables[0], self.conses.young_unmarked()),
            first_miss(&reached.tables[1], self.closures.young_unmarked()),
            first_miss(&reached.tables[2], self.cells.young_unmarked()),
            first_miss(&reached.tables[3], self.objects.young_unmarked()),
        ];
        for ((name, tag), entry) in TABLES.into_iter().zip(missed) {
            if let Some(i) = entry {
                let holder = self.holder(&reached, Value::reference(i + usize::from(tag == 0), tag));
                panic!("the minor missed a young {name} entry, {holder}: young entry {i}");
            }
        }
    }

    /// Prefer the old holder whose store the minor may have missed.
    fn holder(&mut self, reached: &Reached, missed: Value) -> String {
        let mut pending = Pending::default();
        let mut young = None;
        for (t, table) in reached.tables.iter().enumerate() {
            for i in (0..table.len()).filter(|&i| table[i]) {
                pending.values.clear();
                pending.code.clear();
                pending.native.clear();
                self.reference_entry(t, i, &mut pending);
                let Some(slot) = pending.values.iter().position(|&v| v == missed) else { continue };
                let (old, dirty) = match t {
                    0 => (self.conses.old(i), self.conses.stored_into(i)),
                    1 => (self.closures.old(i), self.closures.stored_into(i)),
                    2 => (self.cells.old(i), self.cells.stored_into(i)),
                    _ => (self.objects.old(i), self.objects.stored_into(i)),
                };
                let generation = match (old, dirty) { (true, true) => "an old and dirty", (true, false) => "an old and clean", (false, _) => "a young" };
                let told = format!("held by {generation} {} entry (entry {i}, value {slot})", TABLES[t].0);
                if old { return told; }
                young.get_or_insert(told);
            }
        }
        young.unwrap_or_else(|| "held by no entry: a root, code or a symbol names it".to_string())
    }

    fn initial_roots(&self, roots: &[Value]) -> Vec<Value> {
        let mut values = roots.to_vec();
        values.extend(self.register_roots().into_iter().flatten().copied());
        values.extend_from_slice(&self.mutator.external_roots);
        values.extend(self.aftermath.doomed());
        values.extend(self.slots.constant_names);
        values.extend(self.terminal_bindings.values());
        values
    }

    fn runtime_roots(&mut self, values: Vec<Value>) -> Pending {
        let mut pending = Pending { values, ..Pending::default() };
        let Pending { values, code, native } = &mut pending;
        let mut push = |v: &mut Value| values.push(*v);
        if let Some(escape) = &mut self.mutator.propagated_escape { escape.visit_values(&mut push); }
        for handler in &mut self.mutator.signal_handlers { handler.visit_values(&mut push); }
        self.mutator.backtrace.visit_values(&mut push);
        self.profiler.visit_values(&mut push);
        self.visit_runtime_tables(&mut push);
        values.extend_from_slice(self.standard_cases.roots());
        values.push(self.mutator.command_point.1);
        self.charsets.trace(values);
        self.mark_external_store_roots(values);
        // HOST(dynamic:saved): verify's reference marker: the saved values are roots it reads again
        for &(slot, old, buffer, _) in &self.mutator.dynamic {
            values.extend([old, self.var(slot), buffer, Value::reference(slot + 1, 7)]);
        }
        self.map_cursors.collector_visit_values(native, 0, &mut |v| values.push(*v));
        // Every symbol but those of an obarray of their own is a root; a
        // buffer-local value is its buffer's (`PerBuffer`).
        for (slot, s) in self.slots.iter().enumerate() {
            if s.home.reclaimable() { continue; }
            symbol_values(values, &self.slots, &self.variable_redirects, slot);
        }
        let active = !self.mutator.stack.at_rest() || !self.owner_turns.none_parked();
        code.extend((0..self.request_code.live.len()).filter(|&id| self.request_code.live[id] && (active || self.request_code.permanent[id])));
        self.source_code_roots(code);
        // Enumerate suspended engines independently of the marker's iterator.
        for engine in self.mutator_rest.suspended.iter_mut().chain(self.owner_turns.all_mut().flat_map(|turn| &mut turn.rest.suspended)) {
            engine.visit_values(&mut |v| values.push(*v));
        }
        self.owner_turns.visit_roots(&mut |v| values.push(*v));
        pending
    }

    fn reference_walk(&mut self, roots: Vec<Value>) -> Reached {
        let mut reached = Reached {
            tables: [vec![false; self.conses.len()], vec![false; self.closures.len()], vec![false; self.cells.len()], vec![false; self.objects.len()]],
            functions: vec![false; self.functions.len()],
            regions: vec![false; self.regions.len()],
            symbols: HashSet::default(),
        };
        let mut pending = self.runtime_roots(roots);
        loop {
            while let Some(id) = pending.code.pop() {
                if !first(&mut reached.functions, id) { continue; }
                pending.function(&self.functions[id]);
                for program in self.programs() {
                    program.lowered_values(id, &mut |v| pending.values.push(v), &mut |f| pending.code.push(f));
                }
            }
            let Some(v) = pending.values.pop() else { return reached };
            if Self::image_value(v) {
                let id = crate::frozen::region_of(v.payload());
                if id != 0 && !std::mem::replace(&mut reached.regions[id], true) {
                    pending.values.extend_from_slice(self.regions.symbols(id));
                }
            } else if v.tag() == 7 && v != Value::UNBOUND {
                let slot = v.payload() - 1;
                if self.reclaimable(slot) && reached.symbols.insert(slot) {
                    symbol_values(&mut pending.values, &self.slots, &self.variable_redirects, slot);
                }
            } else if let Some((t, i)) = reached.first_entry(v) {
                self.reference_entry(t, i, &mut pending);
            }
        }
    }

    /// Read direct edges both on first visit and when identifying a missed store.
    fn reference_entry(&mut self, t: usize, i: usize, pending: &mut Pending) {
        match t {
            0 => pending.values.extend([self.conses[i].0, self.conses[i].1]),
            1 => {
                let closure = &self.closures[i];
                pending.values.extend_from_slice(&closure.captures);
                pending.values.extend_from_slice(&closure.metadata);
                pending.values.push(closure.document);
                pending.code.push(closure.function);
            }
            2 => pending.values.push(self.cell_pairs.get(i).unwrap_or(self.cells[i])),
            _ => pending.object(&mut self.objects.collector_entries_mut()[i], &self.store_pool),
        }
    }
}

impl Reached {
    fn first_entry(&mut self, v: Value) -> Option<(usize, usize)> {
        if v == Value::NIL { return None; }
        let tag = v.tag();
        let t = TABLES.iter().position(|&(_, kind)| kind == tag)?;
        let i = v.payload() - usize::from(tag == 0);
        first(&mut self.tables[t], i).then_some((t, i))
    }
}

fn symbol_values(values: &mut Vec<Value>, slots: &Slots, redirects: &[Option<VariableRedirect>], slot: usize) {
    let s = &slots[slot];
    let name = slots.names()[slot];
    values.extend(if s.home.reclaimable() {
        [name, s.raw_value(), s.function, s.macro_cell, s.plist]
    } else {
        [s.function, s.macro_cell, s.plist, s.raw_value(), name]
    });
    if let Some(Some(VariableRedirect::Alias(target))) = redirects.get(slot) {
        values.push(Value::reference(target + 1, 7));
    }
}

impl Pending {
    fn object(&mut self, object: &mut Object, pool: &StorePool) {
        let Self { values, native, .. } = self;
        let mut push = |v: &mut Value| values.push(*v);
        match object {
            Object::Vector(slots) | Object::Record(slots) => values.extend_from_slice(slots),
            Object::Finalizer(function) | Object::SymbolWithPos(function, _) => push(function),
            Object::String(s) | Object::RawString(s) => pool.trace_runs_props(s.properties.runs(), s.properties.has_uninterned_key(), |v| values.push(v)),
            Object::HashTable(t) if t.weakness == hash::Weakness::None => t.visit_values(&mut push),
            Object::CharTable(t) => t.collector_visit_values(native, 0, &mut push),
            Object::SubCharTable(node) => char_table::collector_visit_node(node, native, 0, &mut push),
            Object::Window(w) => w.visit_values(&mut push),
            Object::Frame(f) => f.visit_values(&mut push),
            Object::Terminal(t) => t.visit_values(&mut push),
            Object::WindowConfiguration(c) => c.visit_values(&mut push),
            Object::Treesit(t) => t.visit_values(&mut push),
            Object::Process(p) => p.visit_values(&mut push),
            Object::Buffer(b) => {
                b.visit_values(&mut push);
                if b.base == Value::NIL { pool.trace_runs_props(b.store().props(), b.has_uninterned_key, |v| values.push(v)); }
            }
            Object::ByteBuffer(b) => {
                b.visit_values(&mut push);
                pool.trace_byte_buffer_props(b, |v| values.push(v));
            }
            Object::Marker(m) => m.visit_values(&mut push),
            Object::Overlay(o) => o.visit_values(&mut push),
            Object::Obarray(t) => t.visit_values(&mut push),
            Object::HashTable(_) | Object::Float(_) | Object::Bignum(_) | Object::BoolVector(_) | Object::Bytes(..)
            | Object::FileChunks(_) | Object::SyntaxTable(_) | Object::Sqlite(_) | Object::Backing(_) | Object::Free => {}
        }
    }

    fn function(&mut self, function: &Function) {
        let Self { values, code, .. } = self;
        for mut op in function.code.iter().copied() {
            op.visit_values(&mut |v| values.push(*v));
            if let Op::Closure(_, child, _) = op { code.push(child); }
        }
        values.extend(function.lazy.iter().chain(&function.source).map(|lazy| lazy.body));
        code.extend(function.current);
        if let Some(body) = &function.pending {
            values.extend_from_slice(&body.values);
            code.extend_from_slice(&body.children);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_case_roots_survive_without_buffers_or_extra_slots() {
        let mut vm = Vm::new();
        vm.set_gc_verify(true);
        let mut leaf = crate::prim::Leaf::new(&mut vm);
        leaf.vector(&[]); // Leave a hole before all four tables for compaction.
        let down = leaf.standard_case_table().ok().unwrap();
        let before = *vm.standard_cases.roots();
        vm.char_table_mut(down).unwrap().set_extras(&[Value::NIL; 3]);
        vm.char_table_mut(before[2]).unwrap().set_extra(2, Value::NIL);
        let serials = before.map(|root| vm.char_table_serial(root));
        assert!(!serials.contains(&0));

        let reference = vm.runtime_roots(Vec::new());
        assert!(before.iter().all(|root| reference.values.contains(root)));
        assert!(vm.collect_minor(&[]));
        vm.collect_compacting();
        let after = *vm.standard_cases.roots();
        assert!(before.into_iter().zip(after).all(|(old, new)| old != new));
        assert_eq!(after.map(|root| vm.char_table_serial(root)), serials);
        let leaf = crate::prim::Leaf::new(&mut vm);
        for (kind, root) in after.into_iter().enumerate() {
            assert!(leaf.native_case_mapping(root, kind));
        }
    }

    /// A VM whose old list was given a young cons, and that cons's index: the
    /// store a minor has to learn of.
    fn stored() -> (Vm, usize) {
        let mut vm = Vm::new();
        vm.eval_source_raw("(setq oracle-list (list 1 2 3))").unwrap();
        vm.collect(&mut []);
        let young = vm.eval_source_raw("(setcar oracle-list (list 4))").unwrap();
        (vm, young.payload())
    }

    /// A stand-in for a minor's mark: every entry in use but conses entry
    /// SKIP is marked.
    fn mark_all_but(vm: &mut Vm, skip: Option<usize>) {
        for i in (0..vm.conses.len()).filter(|&i| Some(i) != skip) { if !vm.conses.is_free(i) { vm.conses.mark(i); } }
        for i in 0..vm.closures.len() { if !vm.closures.is_free(i) { vm.closures.mark(i); } }
        for i in 0..vm.cells.len() { if !vm.cells.is_free(i) { vm.cells.mark(i); } }
        for i in 0..vm.objects.len() { if !vm.objects.is_free(i) { vm.objects.mark(i); } }
    }

    #[test]
    fn the_oracle_passes_a_mark_that_holds_every_young_entry() {
        let (mut vm, young) = stored();
        assert!(!vm.conses.old(young), "the cons stored is young");
        mark_all_but(&mut vm, None);
        vm.check_minor(&[], &vec![true; vm.regions.len()]);
        vm.clear_marks();
    }

    #[test]
    #[should_panic(expected = "the minor missed a young conses entry, held by an old and dirty conses entry")]
    fn the_oracle_names_a_young_entry_the_mark_missed_and_its_old_holder() {
        let (mut vm, young) = stored();
        mark_all_but(&mut vm, Some(young));
        vm.check_minor(&[], &vec![true; vm.regions.len()]);
    }

    #[test]
    #[should_panic(expected = "the minor missed a young conses entry, held by an old and dirty objects entry")]
    fn the_oracle_prefers_an_old_vector_over_a_young_cons_holding_the_same_entry() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(setq oracle-vector (vector nil nil))").unwrap();
        vm.collect(&mut []);
        let young = vm.eval_source_raw("(car (setq also-held (list (aset oracle-vector 1 (list 4)))))").unwrap();
        mark_all_but(&mut vm, Some(young.payload()));
        vm.check_minor(&[], &vec![true; vm.regions.len()]);
    }

    #[test]
    fn the_oracle_passes_a_minor_that_promoted_everything() {
        let (mut vm, young) = stored();
        vm.settle_generations();
        assert!(vm.conses.old(young));
        vm.check_minor(&[], &vec![true; vm.regions.len()]);
    }
}

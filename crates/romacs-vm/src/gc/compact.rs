//! Move the live heap and forward every reference to it. Each table
//! decides where its entries go before any of the four start moving.
use super::{MarkState, visit_function_values};
use crate::{Arc, Closure, HashSet, Value, Vm, char_table, data, table::Relocation, threaded};

impl Vm {
    pub(super) fn compact_heap(&mut self, roots: &mut [Value], own_symbols: &[usize], state: &mut MarkState, pads: usize) {
        let conses = self.conses.compaction_map(pads);
        let closures = self.closures.compaction_map(pads);
        let cells = self.cells.compaction_map(pads);
        let objects = self.objects.compaction_map(pads);
        let mut rewrite = |v: &mut Value| {
            // Frozen references never move. Objects use one-based payloads.
            if Self::image_value(*v) { return; }
            let (map, offset) = match v.tag() {
                0 if *v != Value::NIL => (&objects, 1),
                3 => (&conses, 0),
                4 => (&closures, 0),
                5 => (&cells, 0),
                _ => return,
            };
            let Some(i) = map.destination(v.payload() - offset) else { panic!("rewriting an unmarked root") };
            *v = Value::reference(i + offset, v.tag());
        };
        self.compact_values(&conses, &closures, &cells, &rewrite);
        self.rewrite_root_slots(roots, &mut rewrite);
        self.rewrite_globals(own_symbols, &state.obarray_symbols_live.reached, &mut rewrite);
        self.compact_objects(&objects, &mut state.native_nodes, &mut rewrite);
        self.rewrite_code(&mut rewrite);
        // Stress fillers: unreachable, so the next collection drops them.
        self.conses.collector_prepend(conses.padding, || (Value::NIL, Value::NIL));
        self.closures.collector_prepend(closures.padding, || Closure { function: 0, captures: vec![], metadata: vec![], document: Value::NIL });
        self.cells.collector_prepend(cells.padding, || Value::NIL);
        self.objects.collector_prepend(objects.padding, || data::Object::String(Box::new(data::LispString::from_bytes(vec![], true))));
    }

    /// Move conses, closures and cells, using the same map to
    /// forward the lexical pair index before the cells move.
    fn compact_values(&mut self, conses: &Relocation, closures: &Relocation, cells: &Relocation, rewrite: &impl Fn(&mut Value)) {
        self.conses.collector_compact(conses, |p| {
            rewrite(&mut p.0);
            rewrite(&mut p.1);
        });
        self.closures.collector_compact(closures, |c| {
            for v in c.captures.iter_mut().chain(c.metadata.iter_mut()) {
                rewrite(v);
            }
            rewrite(&mut c.document);
        });
        self.cell_pairs.rewrite(|i, mut pair| {
            let index = cells.destination(i)?;
            rewrite(&mut pair);
            Some((index, pair))
        });
        self.cells.collector_compact(cells, rewrite);
    }

    /// Forward the caller's roots and the evaluator and buffer roots at
    /// the collection boundary. A terminal binding retains its saved maps.
    fn rewrite_root_slots(&mut self, roots: &mut [Value], rewrite: &mut impl FnMut(&mut Value)) {
        // The traced register slots (`register_roots`); above the tops is NIL.
        let tops = self.register_tops();
        let registers = self.mutator.stack.files_mut().zip(tops);
        for v in roots
            .iter_mut()
            .chain(registers.flat_map(|(file, top)| file[..top].iter_mut()))
            .chain(self.mutator.external_roots.iter_mut())
            .chain(self.mutator.parked_bases.iter_mut().flatten())
            .chain(self.terminal_bindings.visit_values())
        {
            rewrite(v);
        }
        for turn in self.owner_turns.all_mut() {
            let tops = threaded::register_tops(&turn.mutator, &turn.rest, &self.functions);
            for (file, top) in turn.mutator.stack.files_mut().zip(tops) {
                file[..top].iter_mut().for_each(&mut *rewrite);
            }
            turn.mutator.thrown_no_catch.iter_mut().for_each(&mut *rewrite);
        }
        self.visit_turn_roots(rewrite);
        self.buffer_order.visit_values(rewrite);
    }

    fn rewrite_globals(&mut self, own_symbols: &[usize], live: &HashSet<usize>, rewrite: &mut impl Fn(&mut Value)) {
        if let Some(escape) = &mut self.mutator.propagated_escape {
            escape.visit_values(rewrite);
        }
        for v in &mut self.mutator.thrown_no_catch {
            rewrite(v);
        }
        for handler in &mut self.mutator.signal_handlers {
            handler.visit_values(rewrite);
        }
        self.mutator.backtrace.visit_values(rewrite);
        self.profiler.visit_values(rewrite);
        self.reclaim_obarray_symbols(own_symbols, live);
        for name in self.slots.collector_names_mut() { rewrite(name); }
        for s in self.slots.collector_iter_mut() {
            rewrite(s.raw_value_mut());
            for v in [&mut s.function, &mut s.plist, &mut s.macro_cell] { rewrite(v); }
        }
        self.visit_runtime_tables(rewrite);
        for v in &mut self.standard_case_tables { rewrite(v); }
        rewrite(&mut self.mutator.command_point.1);
        self.aftermath.rewrite(rewrite);
        self.charsets.rewrite(rewrite);
        // HOST(dynamic:saved): collector: forwards the saved values and buffers
        for (_, v, buffer, _) in &mut self.mutator.dynamic {
            rewrite(v);
            rewrite(buffer);
        }
        // Keyed by the list's bits, which move with it.
        self.lambda_lists = std::mem::take(&mut self.lambda_lists).into_iter().map(|(list, mut entry)| {
            let mut list = Value(list);
            rewrite(&mut list);
            entry.visit_values(rewrite);
            (list.0, entry)
        }).collect();
    }

    fn compact_objects(&mut self, map: &Relocation, native_nodes: &mut HashSet<usize>, rewrite: &mut impl Fn(&mut Value)) {
        // Forward each physical native slot once, even when several live
        // cursors retain the same subtree (possibly detached from its table).
        native_nodes.clear();
        // Keyed by object index, as `cell_pairs' by cell: what died leaves
        // it, the rest follow their objects.
        if let Some(referrers) = &mut self.referrers {
            referrers.forward(|i| map.destination(i));
        }
        self.objects.collector_compact(map, |object| object.forward(native_nodes, rewrite));
        // With the tables' nodes forwarded above, so a subtree a cursor shares
        // with its table moves once.
        self.map_cursors.collector_visit_values(native_nodes, 0, rewrite);
        // Reclaim dead store handles after dead buffers/strings are dropped above,
        // then forward only live pool values.
        self.store_pool.reclaim_dead();
        self.store_pool.rewrite(rewrite);
    }

    fn rewrite_code(&mut self, rewrite: &mut impl FnMut(&mut Value)) {
        for f in self.functions.collector_iter_mut() {
            // Function Arcs are private to this VM; no executable shares IR.
            let f = Arc::get_mut(f).expect("source IR must be exclusively owned at a wait point");
            // Retired functions dropped their bodies before forwarding, so
            // every body still present was marked through its function.
            visit_function_values(f, rewrite);
        }
        for program in self.programs_mut() {
            program.visit_values(rewrite);
        }
        for engine in self.mutator_rest.suspended.iter_mut().chain(self.owner_turns.all_mut().flat_map(|turn| &mut turn.rest.suspended)) {
            engine.visit_values(rewrite);
        }
    }
}

impl data::Object {
    fn forward(&mut self, native_nodes: &mut HashSet<usize>, rewrite: &mut impl FnMut(&mut Value)) {
        match self {
            Self::Vector(values) | Self::Record(values) => {
                for v in values {
                    rewrite(v);
                }
            }
            Self::Window(w) => w.visit_values(rewrite),
            Self::Frame(f) => f.visit_values(rewrite),
            Self::Terminal(t) => t.visit_values(rewrite),
            Self::WindowConfiguration(c) => c.visit_values(rewrite),
            Self::Treesit(t) => t.visit_values(rewrite),
            Self::Finalizer(function) | Self::SymbolWithPos(function, _) => rewrite(function),
            Self::Process(p) => p.visit_values(rewrite),
            Self::Buffer(t) => t.visit_values(rewrite),
            Self::ByteBuffer(t) => t.visit_values(rewrite),
            Self::Marker(m) => m.visit_values(rewrite),
            Self::Overlay(o) => o.visit_values(rewrite),
            Self::HashTable(t) => t.forward(rewrite),
            Self::Obarray(t) => t.visit_values(rewrite),
            Self::CharTable(t) => t.collector_visit_values(native_nodes, 0, rewrite),
            Self::SubCharTable(node) => char_table::collector_visit_node(node, native_nodes, 0, rewrite),
            Self::String(_)
            | Self::RawString(_)
            | Self::Float(_)
            | Self::Bignum(_)
            | Self::BoolVector(_)
            | Self::Bytes(..)
            | Self::Sqlite(_) | Self::Backing(_) | Self::FileChunks(_)
            | Self::Free | Self::SyntaxTable(_) => {}
        }
    }
}

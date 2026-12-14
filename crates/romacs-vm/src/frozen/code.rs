//! Code graphs (O7m §2.2, §2.3): the frozen encoding extended to closures,
//! capture cells, function code and subrs, `VM2FRZ03`. Only a seed
//! (`seed.rs`) is encoded so: `freeze`, `thaw` and a plain send stay
//! `VM2FRZ01` and refuse code. A receiver places a code graph as private,
//! mutable copies, never in a region, by reservation as compiled Lisp
//! installs a unit (`function_codec::install`): eager bodies pending over
//! the received bytes, lazy bodies lazy, compiled at their first call. No
//! Lisp runs and nothing collects while it does, and a failure leaves only
//! what a collection reclaims.
//!
//! Functions are encoded by the shared function codec, a body's values as
//! the graph's edge words (`Ref::Node`), its symbols as the graph's symbol
//! descriptors. Subrs go by name. The compiler's names a capture layout or
//! a lazy body keeps (`Name::Generated`) are made afresh in the receiver in
//! the order the sender made them, so a lazy body's capture layout, sorted
//! by name, keeps its order.
use super::{
    Arc, Closure, Counts, Decoded, Edge, Function, GeneratedName, HashMap, HashSet, Label, LazyBody, Name, NameSet, Op, Form,
    Reader, Refusal, Result, Step, Value, Vm, Walk, Writer, decode_data, expand, prim,
};
use crate::compiled_lisp::codec::{Reader as Bytes, Writer as Out};
use crate::function_codec::{self, BodyRefs, CodeRefs, Ref, Symbols};

mod lazy;
use lazy::LazyParts;

const MAGIC: &[u8; 8] = b"VM2FRZ03";
/// The magic, then eleven words: the counts of conses, objects, symbols,
/// closures, cells, functions, subrs and generated names; the blob's
/// length; the root; the code format.
const HEADER: usize = 8 + 8 * 11;
const EAGER: u8 = 0;
const LAZY: u8 = 1;
/// A lazy name's kinds: an interned name, a generated name with a symbol
/// (its descriptor), one without (its index among the anonymous ones).
const NAME_SOURCE: u8 = 0;
const NAME_SYMBOL: u8 = 1;
const NAME_ANONYMOUS: u8 = 2;

/// The code format a graph's bodies are in: a hash (FNV-1a) of the
/// compiler's identity.
pub(super) fn code_format() -> u64 {
    crate::COMPILER_ID.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// Whether BYTES are a code graph.
pub(super) fn is_code(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// What stops a walk.
pub(super) enum Stop {
    Refused(Refusal),
    TooLarge,
    Unavailable(String),
}

enum Item { Value(Value, Option<usize>, Label), Function(usize, Option<usize>) }

/// A cons the encoding makes of its own, never consed in the VM (a
/// seed's list structure), or a value the walk entered.
#[derive(Clone, Copy)]
pub(super) enum Spine { Value(Value), Cons(usize) }

/// Where a walk was, to roll an entry back to.
#[derive(Clone, Copy)]
pub(super) struct Mark { nodes: usize, conses: usize, objects: usize, symbols: usize, closures: usize, cells: usize, subrs: usize, functions: usize }

/// The walk of a code graph: the data walk (`Walk`) and the code it
/// reaches, its work counted against one budget.
pub(super) struct CodeWalk<'a> {
    pub(super) data: Walk<'a>,
    closures: Vec<usize>,
    cells: Vec<usize>,
    subrs: Vec<usize>,
    functions: Vec<(usize, Arc<Function>)>,
    function_of: HashMap<usize, usize>,
    /// Each symbol descriptor's symbol, NIL for a name the encoding added.
    symbol_values: Vec<Value>,
    names: HashMap<String, usize>,
    anonymous: Vec<GeneratedName>,
    anonymous_of: HashMap<GeneratedName, usize>,
    spine: Vec<(Spine, Spine)>,
    /// The table of each command's `(SPEC . THUNK)` by its closure, or
    /// nil: read per closure, never copied.
    interactive: Value,
    pub(super) work: usize,
}

impl<'a> CodeWalk<'a> {
    pub(super) fn new(vm: &'a Vm) -> Self {
        let interactive = vm.names.get(prim::INTERACTIVE_TABLE).map_or(Value::NIL, |&slot| vm.var(slot));
        CodeWalk { data: Walk::new(vm), closures: vec![], cells: vec![], subrs: vec![], functions: vec![], function_of: HashMap::default(),
                   symbol_values: vec![], names: HashMap::default(), anonymous: vec![], anonymous_of: HashMap::default(),
                   spine: vec![], interactive, work: 0 }
    }

    /// CLOSURE's `(SPEC . THUNK)`, when it is a command.
    fn interactive(&self, closure: Value) -> Option<Value> {
        if self.interactive == Value::NIL || self.interactive == Value::UNBOUND { return None; }
        self.data.vm.eq_hash_get(self.interactive, closure)
    }

    pub(super) fn mark(&self) -> Mark {
        Mark { nodes: self.data.nodes.len(), conses: self.data.cons_nodes.len(), objects: self.data.object_nodes.len(),
               symbols: self.data.symbols.len(), closures: self.closures.len(), cells: self.cells.len(), subrs: self.subrs.len(),
               functions: self.functions.len() }
    }

    /// Forget everything entered since MARK; the work stays spent.
    pub(super) fn rollback(&mut self, mark: Mark) {
        for node in self.data.nodes.drain(mark.nodes..) {
            self.data.memo.remove(&node.value.0);
        }
        for symbol in self.symbol_values.drain(mark.symbols..) {
            self.data.symbol_memo.remove(&symbol.0);
        }
        for (id, _) in self.functions.drain(mark.functions..) {
            self.function_of.remove(&id);
        }
        self.data.symbols.truncate(mark.symbols);
        self.data.cons_nodes.truncate(mark.conses);
        self.data.object_nodes.truncate(mark.objects);
        self.closures.truncate(mark.closures);
        self.cells.truncate(mark.cells);
        self.subrs.truncate(mark.subrs);
    }

    /// A cons of the encoding's own, of CAR and CDR.
    pub(super) fn cons(&mut self, car: Spine, cdr: Spine) -> Spine {
        self.spine.push((car, cdr));
        Spine::Cons(self.spine.len() - 1)
    }

    fn spine_edge(&self, spine: Spine) -> Edge {
        match spine {
            Spine::Value(v) => self.data.edge(v),
            Spine::Cons(i) => Edge::Cons(self.data.cons_nodes.len() + i),
        }
    }

    /// The symbols entered since MARK: what the entry mentions.
    pub(super) fn mentions(&self, mark: Mark) -> &[Value] {
        &self.symbol_values[mark.symbols..]
    }

    /// Enter everything ROOT reaches, the work within LIMIT. Every edge
    /// followed is work, an immediate or one entered already too; so is a
    /// function's every op and each 64 bytes of an object's payload or a
    /// function's held body. Work is spent, and checked, before the work
    /// it pays for is done: a value is entered only if its payload and the
    /// edges it adds fit, a body decoded only if its bytes fit, its ops
    /// read only if they fit. It bounds the allocation and the work
    /// enqueued, except what sizing one object does before the fit is
    /// decided: a string's sizing reads, allocates and sorts every property
    /// on a character, a char table's visits its raw spans, and a cold
    /// mapped body's reads its bytes, each linear in that object, which the
    /// sender holds already.
    pub(super) fn walk(&mut self, root: Value, limit: usize) -> std::result::Result<(), Stop> {
        let mut items = vec![Item::Value(root, None, Label::Root)];
        let mut found = vec![];
        while let Some(item) = items.pop() {
            self.work += 1;
            if self.work > limit { return Err(Stop::TooLarge); }
            match item {
                Item::Value(value, parent, label) => {
                    if value == Value::UNBOUND && !matches!(label, Label::Cell) {
                        // Only a forwarded late cell holds the unbound marker.
                        return Err(Stop::Refused(self.data.refuse(value, parent, label)));
                    }
                    let (payload, edges) = self.data.ahead(value, limit.saturating_sub(self.work));
                    self.work += payload;
                    if self.work + edges > limit { return Err(Stop::TooLarge); }
                    let step = self.data.step(value, parent, label, &mut found);
                    items.extend(found.drain(..).map(|(v, p, l)| Item::Value(v, p, l)));
                    match step.map_err(Stop::Refused)? {
                        Step::New if value.tag() == 7 => self.symbol_values.push(value),
                        Step::Seen | Step::New => {}
                        Step::Code(node) => self.enter_code(value, node, &mut items)?,
                    }
                }
                Item::Function(id, parent) => {
                    if !self.function_of.contains_key(&id) {
                        self.enter_function(id, parent, &mut items, limit)?;
                    }
                }
            }
        }
        if self.work > limit { return Err(Stop::TooLarge); }
        Ok(())
    }

    fn enter_code(&mut self, value: Value, node: usize, items: &mut Vec<Item>) -> std::result::Result<(), Stop> {
        let vm = self.data.vm;
        let parent = Some(node);
        match value.tag() {
            4 => {
                let Some(closure) = value.index_if(4).and_then(|i| vm.closures.get(i)) else { return Err(Stop::Refused(self.data.refusal(node))) };
                self.data.memo.insert(value.0, Edge::Closure(self.closures.len()));
                self.closures.push(node);
                items.push(Item::Function(closure.function, parent));
                if let Some(entry) = self.interactive(value) { items.push(Item::Value(entry, parent, Label::Interactive)); }
                items.push(Item::Value(closure.document, parent, Label::Document));
                items.extend(closure.metadata.iter().enumerate().rev().map(|(i, &v)| Item::Value(v, parent, Label::Metadata(i))));
                items.extend(closure.captures.iter().enumerate().rev().map(|(i, &v)| Item::Value(v, parent, Label::Capture(i))));
            }
            5 => {
                let Some(cell) = value.index_if(5) else { return Err(Stop::Refused(self.data.refusal(node))) };
                self.data.memo.insert(value.0, Edge::Cell(self.cells.len()));
                self.cells.push(node);
                let content = vm.cell_pairs.get(cell).unwrap_or_else(|| vm.read_capture_cell(cell));
                items.push(Item::Value(content, parent, Label::Cell));
            }
            _ => {
                if prim::name(value).is_none() { return Err(Stop::Refused(self.data.refusal(node))); }
                self.data.memo.insert(value.0, Edge::Subr(self.subrs.len()));
                self.subrs.push(node);
            }
        }
        Ok(())
    }

    /// Visit the current version under the closure's stable ID.
    /// Charge the held bytes / 64 and each op to LIMIT before visiting its edges.
    fn enter_function(&mut self, id: usize, parent: Option<usize>, items: &mut Vec<Item>, limit: usize) -> std::result::Result<(), Stop> {
        let vm = self.data.vm;
        let anchor = vm.functions.get(id).ok_or_else(|| Stop::Unavailable("invalid function".into()))?;
        let version = anchor.current.unwrap_or(id);
        let f = &vm.functions[version];
        self.work += f.pending.as_ref().map_or(0, |p| p.body.len()) / 64;
        if self.work > limit { return Err(Stop::TooLarge); }
        // Decode without installing. A seed leaves the sender's pending
        // bodies held, and its lazy bodies still lazy.
        let f = if f.lazy.is_none() && f.pending.is_some() {
            Arc::new(vm.decode_pending(version).map_err(Stop::Unavailable)?)
        } else {
            Arc::clone(f)
        };
        self.work += f.code.len();
        if self.work > limit { return Err(Stop::TooLarge); }
        self.function_of.insert(id, self.functions.len());
        let mut constants = 0;
        let mut constant = |v: Value, items: &mut Vec<Item>| {
            items.push(Item::Value(v, parent, Label::Constant(constants)));
            constants += 1;
        };
        let mut objects = |forms: &[Form], items: &mut Vec<Item>| {
            form_objects(forms, &mut |object| {
                if let Ok(value) = object.value(vm) { constant(value, items); }
            });
        };
        if let Some(params) = &f.params { objects(params, items); }
        if let Some(lazy) = &f.lazy {
            items.push(Item::Value(lazy.body, parent, Label::Body));
            objects(&lazy.args, items);
        }
        for op in &f.code {
            match *op {
                Op::Const(_, v) | Op::Condition(_, v, _) => constant(v, items),
                Op::Closure(_, child, _) => items.push(Item::Function(child, parent)),
                op => if let Some(slot) = op_symbol(op) { items.push(Item::Value(Value::reference(slot + 1, 7), parent, Label::Root)) },
            }
        }
        self.functions.push((id, f));
        Ok(())
    }
}

/// Visit header objects in the same order as the function codec.
fn form_objects(forms: &[Form], visit: &mut impl FnMut(&crate::handle::FormObject)) {
    for form in forms {
        match form {
            Form::Object(object) => visit(object),
            Form::List(items) | Form::Vector(items) => form_objects(items, visit),
            Form::Dotted(items, tail) => {
                form_objects(items, visit);
                form_objects(std::slice::from_ref(tail), visit);
            }
            _ => {}
        }
    }
}

/// The symbol slot OP names, if it names one.
fn op_symbol(op: Op) -> Option<usize> {
    match op {
        Op::Global(_, s) | Op::SetGlobal(s, _) | Op::Bind(s, _) | Op::BindLate(s, _) | Op::ReadLate(_, _, s) | Op::WriteLate(_, _, s)
        | Op::Define(s, _) | Op::DefineMacro(s, _) | Op::Direct(_, s, ..) | Op::Sealed(_, s, ..) => Some(s),
        _ => None,
    }
}

impl CodeRefs for CodeWalk<'_> {
    fn vm(&self) -> &Vm {
        self.data.vm
    }
    fn value(&mut self, v: Value) -> Result<Ref> {
        Ok(match v.tag() {
            _ if v == Value::NIL => Ref::Nil,
            _ if v == Value::TRUE => Ref::True,
            1 => Ref::Fixnum(v.as_integer()?),
            7 if v != Value::UNBOUND => self.symbol(v.index(7)? - 1)?,
            _ => Ref::Node(usize::try_from(self.data.edge(v).word()).map_err(|_| "edge out of range")?),
        })
    }
    fn name(&mut self, name: &str) -> usize {
        let vm = self.data.vm;
        if let Some(&slot) = vm.names.get(name) && vm.named_slot(slot) {
            return self.descriptor(Value::reference(slot + 1, 7));
        }
        if let Some(&d) = self.names.get(name) { return d; }
        self.names.insert(name.to_owned(), self.data.symbols.len());
        self.data.symbols.push((name.to_owned(), true));
        self.symbol_values.push(Value::NIL);
        self.data.symbols.len() - 1
    }
    fn symbol(&mut self, slot: usize) -> Result<Ref> {
        let d = self.descriptor(Value::reference(slot + 1, 7));
        Ok(if self.data.symbols[d].1 { Ref::Name(d) } else { Ref::Uninterned(d) })
    }
    fn function(&mut self, id: usize) -> Result<usize> {
        self.function_of.get(&id).copied().ok_or_else(|| "a function outside the graph".into())
    }
}

impl CodeWalk<'_> {
    /// SYMBOL's descriptor, entered now if it has none.
    fn descriptor(&mut self, symbol: Value) -> usize {
        if let Some(&d) = self.data.symbol_memo.get(&symbol.0) { return d; }
        let mut found = vec![];
        let _ = self.data.step(symbol, None, Label::Root, &mut found);
        self.symbol_values.push(symbol);
        self.data.symbol_memo[&symbol.0]
    }

    /// A lazy body's NAME: an interned name, a generated name's symbol, or
    /// a generated name with none.
    fn write_name(&mut self, out: &mut Out, name: &Name) {
        match name {
            Name::Source(name) => { out.byte(NAME_SOURCE); let d = self.name(name); out.n(d); }
            Name::Generated(id) => self.write_generated(out, *id),
        }
    }

    fn write_generated(&mut self, out: &mut Out, id: GeneratedName) {
        if let Some(slot) = self.data.vm.slots.generated_slot(id) {
            out.byte(NAME_SYMBOL);
            let d = self.descriptor(Value::reference(slot + 1, 7));
            out.n(d);
        } else {
            out.byte(NAME_ANONYMOUS);
            let next = self.anonymous.len();
            let k = *self.anonymous_of.entry(id).or_insert(next);
            if k == next { self.anonymous.push(id); }
            out.n(k);
        }
    }

    fn encode_function(&mut self, f: &Function) -> Result<Vec<u8>> {
        if let Some(lazy) = &f.lazy {
            let mut out = Out::default();
            out.byte(LAZY);
            function_codec::write_header(self, &mut out, f)?;
            self.write_lazy(&mut out, lazy)?;
            Ok(out.bytes)
        } else {
            let mut bytes = vec![EAGER];
            bytes.extend(function_codec::encode(self, f)?);
            Ok(bytes)
        }
    }

    /// The generated names in the order the sender made them, as
    /// (kind, index): a symbol's descriptor or an anonymous name's index.
    fn generated_order(&self) -> Vec<(u8, usize)> {
        let vm = self.data.vm;
        let mut order: Vec<(GeneratedName, u8, usize)> = self.symbol_values.iter().enumerate()
            .filter(|&(d, _)| !self.data.symbols[d].1)
            .filter_map(|(d, v)| Some((vm.slots.identity(v.index_if(7)? - 1)?, NAME_SYMBOL, d)))
            .chain(self.anonymous.iter().enumerate().map(|(k, &id)| (id, NAME_ANONYMOUS, k)))
            .collect();
        order.sort_unstable();
        order.into_iter().map(|(_, kind, i)| (kind, i)).collect()
    }

    /// The encoding of the graph the walk entered, with ROOT.
    pub(super) fn encode(mut self, root: Spine) -> Result<Vec<u8>> {
        let mut function_bytes = Vec::with_capacity(self.functions.len());
        for (_, code) in std::mem::take(&mut self.functions) { function_bytes.push(self.encode_function(&code)?); }
        let generated = self.generated_order();
        let counts = [self.data.cons_nodes.len() + self.spine.len(), self.data.object_nodes.len(), self.data.symbols.len(),
                      self.closures.len(), self.cells.len(), function_bytes.len(), self.subrs.len(), generated.len()];
        let mut w = Writer(MAGIC.to_vec());
        for n in counts { w.u64(n as u64); }
        let blob_at = w.0.len();
        w.u64(0);
        w.u64(self.spine_edge(root).word());
        w.u64(code_format());
        debug_assert_eq!(w.0.len(), HEADER);
        let mut sections = Vec::with_capacity(counts[3..].iter().sum());
        for &node in &self.closures { sections.push(self.closure_entry(self.data.nodes[node].value)?); }
        for &node in &self.cells { sections.push(self.cell_entry(self.data.nodes[node].value)?); }
        sections.extend(function_bytes);
        sections.extend(self.subrs.iter().map(|&node| prim::name(self.data.nodes[node].value).unwrap_or_default().as_bytes().to_vec()));
        for (kind, i) in generated {
            let mut entry = Writer(vec![kind]);
            entry.u64(i as u64);
            sections.push(entry.0);
        }
        let spine = self.spine.iter().map(|&(car, cdr)| (self.spine_edge(car), self.spine_edge(cdr)));
        self.data.write_graph(w, blob_at, spine, sections).map_err(|(_, why)| why)
    }

    fn closure_entry(&self, v: Value) -> Result<Vec<u8>> {
        let closure = v.index_if(4).and_then(|i| self.data.vm.closures.get(i)).ok_or("invalid closure")?;
        let mut w = Writer(vec![]);
        w.u64(self.function_of[&closure.function] as u64);
        for values in [&closure.captures, &closure.metadata] {
            w.u64(values.len() as u64);
            for &c in values { w.u64(self.data.edge(c).word()); }
        }
        w.u64(self.data.edge(closure.document).word());
        w.u64(self.interactive(v).map_or(Value::NIL.0, |entry| self.data.edge(entry).word()));
        Ok(w.0)
    }

    fn cell_entry(&self, v: Value) -> Result<Vec<u8>> {
        let vm = self.data.vm;
        let cell = v.index(5)?;
        let mut w = Writer(vec![]);
        if let Some(pair) = vm.cell_pairs.get(cell) {
            w.u8(1);
            w.u64(self.data.edge(pair).word());
        } else {
            w.u8(0);
            w.u64(self.data.edge(vm.read_capture_cell(cell)).word());
        }
        Ok(w.0)
    }
}

// Decoding.

struct ClosureEntry { function: usize, captures: Vec<Edge>, metadata: Vec<Edge>, document: Edge, interactive: Edge }

enum CellEntry { Content(Edge), Pair(Edge) }

/// A decoded code graph, before it is placed.
struct Graph {
    data: Decoded,
    counts: Counts,
    closures: Vec<ClosureEntry>,
    cells: Vec<CellEntry>,
    functions: Vec<std::ops::Range<usize>>,
    subrs: Vec<String>,
    generated: Vec<(u8, usize)>,
}

fn decode(bytes: &[u8]) -> Result<Graph> {
    if bytes.len() < HEADER || !is_code(bytes) { return Err("not a frozen region".into()); }
    let mut r = Reader::new(bytes, 8)?;
    let mut count = || r.count();
    let (conses, objects, symbols, closures, cells) = (count()?, count()?, count()?, count()?, count()?);
    let (functions, subrs, generated, blob_len) = (count()?, count()?, count()?, count()?);
    let root_word = r.u64()?;
    if r.u64()? != code_format() { return Err("frozen code format differs".into()); }
    let counts = Counts { conses, objects, symbols, closures, cells, subrs };
    let extra = closures + cells + functions + subrs + generated;
    let (data, tail) = decode_data(r, &counts, root_word, extra, blob_len)?;
    let mut at = tail.map(|(range, _)| (&bytes[range.clone()], range));
    let closures = at.by_ref().take(closures).map(|(b, ..)| decode_closure(b, &counts)).collect::<Result<Vec<_>>>()?;
    let cells = at.by_ref().take(cells).map(|(b, ..)| decode_cell(b, &counts)).collect::<Result<Vec<_>>>()?;
    let functions = at.by_ref().take(functions).map(|(_, range)| range).collect();
    let subrs = at.by_ref().take(subrs).map(|(b, ..)| std::str::from_utf8(b).map(str::to_owned).map_err(|_| "frozen subr name is not UTF-8".into()))
        .collect::<Result<Vec<_>>>()?;
    let generated = at.map(|(b, ..)| decode_generated(b)).collect::<Result<Vec<_>>>()?;
    Ok(Graph { data, counts, closures, cells, functions, subrs, generated })
}

fn decode_closure(bytes: &[u8], counts: &Counts) -> Result<ClosureEntry> {
    let mut r = Reader::new(bytes, 0)?;
    // An ordinal into the graph's functions, bounded by `validate`.
    let function = usize::try_from(r.u64()?).map_err(|_| "frozen closure function is invalid")?;
    let mut edges = || -> Result<Vec<Edge>> { let n = r.count()?; (0..n).map(|_| Edge::parse(r.u64()?, counts)).collect() };
    let (captures, metadata) = (edges()?, edges()?);
    let (document, interactive) = (Edge::parse(r.u64()?, counts)?, Edge::parse(r.u64()?, counts)?);
    if !r.done() { return Err("frozen closure has trailing bytes".into()); }
    Ok(ClosureEntry { function, captures, metadata, document, interactive })
}

fn decode_cell(bytes: &[u8], counts: &Counts) -> Result<CellEntry> {
    let mut r = Reader::new(bytes, 0)?;
    let entry = match r.u8()? {
        0 => CellEntry::Content(Edge::parse_content(r.u64()?, counts)?),
        1 => match Edge::parse(r.u64()?, counts)? { pair @ Edge::Cons(_) => CellEntry::Pair(pair), _ => return Err("frozen cell pair is no cons".into()) },
        _ => return Err("frozen cell kind is invalid".into()),
    };
    if !r.done() { return Err("frozen cell has trailing bytes".into()); }
    Ok(entry)
}

fn decode_generated(bytes: &[u8]) -> Result<(u8, usize)> {
    let mut r = Reader::new(bytes, 0)?;
    // An ordinal into the descriptors or the anonymous names, bounded where
    // the names are made (`code_symbols`).
    let entry = (r.u8()?, usize::try_from(r.u64()?).map_err(|_| "frozen generated name is invalid")?);
    if !matches!(entry.0, NAME_SYMBOL | NAME_ANONYMOUS) || !r.done() { return Err("frozen generated name is invalid".into()); }
    Ok(entry)
}

// Placement.

/// What a placement resolves edges and references to: each descriptor's
/// symbol, each closure, cell and subr, and the bases the conses and
/// objects were appended at.
struct Placed {
    symbols: Vec<Value>,
    closures: Vec<Value>,
    cells: Vec<usize>,
    subrs: Vec<Value>,
    conses: usize,
    objects: usize,
    counts: Counts,
}

impl Placed {
    fn value(&self, edge: Edge) -> Value {
        match edge {
            Edge::Immediate(v) => v,
            Edge::Cons(i) => Value::reference(self.conses + i, 3),
            Edge::Object(i) => Value::reference(self.objects + i + 1, 0),
            Edge::Symbol(i) => self.symbols[i],
            Edge::Closure(i) => self.closures[i],
            Edge::Cell(i) => Value::reference(self.cells[i], 5),
            Edge::Subr(i) => self.subrs[i],
            Edge::Unbound => Value::UNBOUND,
        }
    }
    fn resolve(&self, r: Ref) -> Result<Value> {
        Ok(match r {
            Ref::Nil => Value::NIL,
            Ref::True => Value::TRUE,
            Ref::Fixnum(n) => Value::integer(n)?,
            Ref::Name(i) | Ref::Uninterned(i) => *self.symbols.get(i).ok_or("frozen code: bad symbol")?,
            Ref::Node(word) => self.value(Edge::parse(word as u64, &self.counts)?),
            Ref::Primitive(_) => return Err("frozen code names a primitive by number".into()),
        })
    }
}

/// A graph's symbols as placed: each descriptor's symbol and slot, and its
/// anonymous generated names (`Vm::code_symbols`).
type CodeSymbols = (Vec<Value>, Vec<usize>, Vec<GeneratedName>);

/// A decoded graph's functions: each header, its pending body's
/// references when eager, its lazy body when lazy.
type Functions = (Vec<Function>, Vec<Option<BodyRefs>>, Vec<Option<LazyParts>>);

impl Vm {
    /// Place the code graph BYTES as private, mutable values (O7m §2.3):
    /// its root.
    pub(super) fn place_code(&mut self, bytes: &Arc<Vec<u8>>) -> Result<Value> {
        let graph = decode(bytes)?;
        let (symbols, slots, anonymous) = self.code_symbols(&graph)?;
        let subrs = graph.subrs.iter().map(|name| prim::subr_named(name).ok_or_else(|| format!("unknown-subr {name}")))
            .collect::<Result<Vec<_>>>()?;
        let slots = Arc::new(slots);
        let table = Symbols { names: &slots, uninterned: &slots, specials: None };
        let (functions, refs, lazies) = self.code_functions(&graph, bytes, table, &anonymous)?;
        validate(&graph, &functions, &refs, &lazies)?;
        let root = graph.data.root;
        let (_, resolve) = function_codec::install(self, functions, refs, bytes, &slots, |vm, ids| {
            let placed = vm.place_shells(graph, ids, symbols, subrs)?;
            for (lazy, &id) in lazies.into_iter().zip(ids) {
                if let Some(lazy) = lazy { vm.place_lazy(id, lazy, &placed)?; }
            }
            Ok(move |r| placed.resolve(r))
        })?;
        resolve(Ref::Node(usize::try_from(root.word()).map_err(|_| "frozen root is invalid")?))
    }

    /// GRAPH's symbols, interned by name or made afresh, the generated
    /// ones in the order the sender made them; their slots; its anonymous
    /// generated names, made afresh in that order too.
    fn code_symbols(&mut self, graph: &Graph) -> Result<CodeSymbols> {
        let names = &graph.data.symbols;
        let mut symbols: Vec<Option<Value>> = vec![None; names.len()];
        let anonymous_count = graph.generated.iter().filter(|(kind, _)| *kind == NAME_ANONYMOUS).count();
        let mut anonymous: Vec<Option<GeneratedName>> = vec![None; anonymous_count];
        for &(kind, i) in &graph.generated {
            if kind == NAME_SYMBOL {
                let (name, interned) = names.get(i).ok_or("frozen generated name is invalid")?;
                if *interned || symbols[i].is_some() { return Err("frozen generated name is invalid".into()); }
                symbols[i] = Some(self.uninterned_symbol(name));
            } else {
                let slot = anonymous.get_mut(i).filter(|slot| slot.is_none()).ok_or("frozen generated name is invalid")?;
                *slot = Some(expand::generated_id());
            }
        }
        let mut slots = Vec::with_capacity(names.len());
        for ((name, interned), symbol) in names.iter().zip(&mut symbols) {
            let value = match *symbol {
                Some(value) => value,
                None if *interned => self.named_symbol(name),
                None => self.uninterned_symbol(name),
            };
            *symbol = Some(value);
            slots.push(if *interned { self.slot(name) } else { value.index(7)? - 1 });
        }
        Ok((symbols.into_iter().flatten().collect(), slots, anonymous.into_iter().flatten().collect()))
    }

    fn code_functions(&self, graph: &Graph, bytes: &[u8], table: Symbols, anonymous: &[GeneratedName]) -> Result<Functions> {
        let (mut functions, mut refs, mut lazies) = (vec![], vec![], vec![]);
        for range in &graph.functions {
            let mut r = Bytes::new(&bytes[range.clone()]);
            match r.byte()? {
                EAGER => {
                    let (f, body) = function_codec::read_function(&mut r, bytes, table, self)?;
                    functions.push(f);
                    refs.push(Some(body));
                    lazies.push(None);
                }
                LAZY => {
                    let mut params_objects = vec![];
                    functions.push(function_codec::read_header(&mut r, table, self, &mut params_objects)?);
                    refs.push(None);
                    lazies.push(Some(self.read_lazy(&mut r, table, anonymous, params_objects)?));
                }
                _ => return Err("frozen function kind is invalid".into()),
            }
            if !r.done() { return Err("frozen function has trailing bytes".into()); }
        }
        Ok((functions, refs, lazies))
    }

    fn read_name(&self, r: &mut Bytes, kind: u8, table: Symbols, anonymous: &[GeneratedName]) -> Result<Name> {
        let bad = || "frozen lazy name is invalid".to_owned();
        let slot = |r: &mut Bytes| table.names.get(r.n()?).copied().ok_or_else(bad);
        Ok(match kind {
            NAME_SOURCE => Name::Source(self.symbol_names[slot(r)?].clone()),
            NAME_SYMBOL => Name::Generated(self.slots.identity(slot(r)?).ok_or_else(bad)?),
            NAME_ANONYMOUS => Name::Generated(*anonymous.get(r.n()?).ok_or_else(bad)?),
            _ => return Err(bad()),
        })
    }

    /// GRAPH's closure and cell shells, then its conses and objects
    /// (`place_private`): what its edges resolve to.
    fn place_shells(&mut self, graph: Graph, ids: &[usize], symbols: Vec<Value>, subrs: Vec<Value>) -> Result<Placed> {
        let closures = graph.closures.iter()
            .map(|c| self.alloc_closure(Closure { function: ids[c.function], captures: vec![], metadata: vec![], document: Value::NIL }))
            .collect();
        let cells = graph.cells.iter().map(|_| self.alloc_cell(Value::NIL)).collect();
        let placed = Placed { symbols, closures, cells, subrs, conses: self.conses.len(), objects: self.objects.len(), counts: graph.counts };
        self.place_private(graph.data, &|edge| placed.value(edge))?;
        self.fill_code(&graph.closures, &graph.cells, &placed)?;
        Ok(placed)
    }

    /// Fill the closures and cells, pair the cells Lisp held the
    /// lexical pairs of, and register its commands' specs.
    fn fill_code(&mut self, closures: &[ClosureEntry], cells: &[CellEntry], placed: &Placed) -> Result<()> {
        for (entry, &closure) in closures.iter().zip(&placed.closures) {
            let captures: Vec<Value> = entry.captures.iter().map(|&e| placed.value(e)).collect();
            let metadata: Vec<Value> = entry.metadata.iter().map(|&e| placed.value(e)).collect();
            // The funnel charged the closure empty (data.rs `alloc_closure').
            self.allocation.allocated += ((captures.len() + metadata.len()) * size_of::<Value>()) as u64;
            let c = self.closures.entry_mut(closure.index(4)?);
            c.captures = captures;
            c.metadata = metadata;
            c.document = placed.value(entry.document);
        }
        for (entry, &cell) in cells.iter().zip(&placed.cells) {
            match *entry {
                CellEntry::Content(e) => self.cells.set(cell, placed.value(e)),
                CellEntry::Pair(e) => {
                    let pair = placed.value(e);
                    self.cells.set(cell, self.cons_pair(pair)?.1);
                    self.cell_pairs.insert(cell, pair);
                }
            }
        }
        for (entry, &closure) in closures.iter().zip(&placed.closures) {
            let command = placed.value(entry.interactive);
            if command != Value::NIL {
                let (spec, thunk) = self.cons_pair(command)?;
                self.register_interactive_spec(closure, spec, thunk)?;
            }
        }
        Ok(())
    }
}

/// GRAPH's bounds beyond its edges': each closure's function and capture
/// count, each lazy body's layout, and one cell to a lexical pair.
fn validate(graph: &Graph, functions: &[Function], refs: &[Option<BodyRefs>], lazies: &[Option<LazyParts>]) -> Result<()> {
    function_codec::validate(functions, refs)?;
    for closure in &graph.closures {
        if functions.get(closure.function).is_none_or(|f| f.captures != closure.captures.len()) {
            return Err("frozen closure does not match its function".into());
        }
    }
    for (f, lazy) in functions.iter().zip(lazies) {
        if let Some(lazy) = lazy && !lazy.matches_captures(f.captures) {
            return Err("frozen lazy body does not match its function".into());
        }
    }
    let mut pairs = HashSet::default();
    for cell in &graph.cells {
        if let CellEntry::Pair(pair) = cell && !pairs.insert(pair.word()) {
            return Err("frozen cells share a lexical pair".into());
        }
    }
    Ok(())
}

/// Independent wire fixture for (VECTOR . VECTOR). Each two-byte name
/// at an odd index is uninterned, so VM2FRZ03 appends its identity in
/// creation order as a kind byte and an eight-byte descriptor.
#[cfg(test)]
fn shared_vector_encoding(names: &[(String, bool)], code: bool) -> Vec<u8> {
    let count = names.len() as u64;
    let generated = if code { count / 2 } else { 0 };
    let vector = 9 + 8 * count;
    let blob = vector + 2 * count + 9 * generated;
    let mut words = vec![1, 1, count];
    if code { words.extend([0, 0, 0, 0, generated]); }
    words.extend([blob, 3, if code { code_format() } else { 0 }]);
    // Both cons edges name object zero. Its entry starts the table.
    words.extend([8, 8, 0, vector]);
    for i in 0..count {
        words.extend([vector + 2 * i, 2 | (u64::from(i % 2 == 0) << 63)]);
    }
    for i in 0..generated { words.extend([vector + 2 * count + 9 * i, 9]); }
    let mut expected = (if code { b"VM2FRZ03" } else { b"VM2FRZ01" }).to_vec();
    expected.extend(words.into_iter().flat_map(u64::to_le_bytes));
    expected.push(2);
    expected.extend(count.to_le_bytes());
    for i in 1..=count { expected.extend(((i << 3) | 7).to_le_bytes()); }
    for (name, _) in names { expected.extend(name.as_bytes()); }
    for i in 0..generated {
        expected.push(1);
        expected.extend((2 * i + 1).to_le_bytes());
    }
    expected
}

#[test]
fn shared_vectors_keep_their_bytes_and_every_table_range_is_checked() -> Result<()> {
    let mut vm = Vm::new();
    for count in 0..10 {
        let names: Vec<_> = (0..count).map(|i| (format!("q{i}"), i % 2 == 0)).collect();
        let symbols = names.iter().map(|(name, interned)| {
            if *interned { vm.intern(name) } else { vm.uninterned_symbol(name) }
        }).collect();
        let vector = vm.allocate_object(crate::data::Object::Vector(symbols));
        let root = vm.alloc_cons(vector, vector);
        let data = vm.encode_frozen(root).map_err(|_| "a data graph")?;
        let mut walk = CodeWalk::new(&vm);
        assert!(walk.walk(root, usize::MAX).is_ok());
        let code = walk.encode(Spine::Value(root))?;
        assert_eq!(data, shared_vector_encoding(&names, false));
        assert_eq!(code, shared_vector_encoding(&names, true));
        assert_eq!(super::decode(&data)?.symbols, names);
        assert_eq!(decode(&code)?.data.symbols, names);
        for n in 0..data.len() { assert!(super::decode(&data[..n]).is_err()); }
        for n in 0..code.len() { assert!(decode(&code[..n]).is_err()); }
        for i in 0..=names.len() + names.len() / 2 {
            let mut bad = code.clone();
            let at = HEADER + 16 + i * 16;
            bad[at + 8..at + 16].fill(0xff);
            assert!(decode(&bad).is_err());
            if i <= names.len() {
                let mut bad = data.clone();
                let at = super::HEADER + 16 + i * 16;
                bad[at + 8..at + 16].fill(0xff);
                assert!(super::decode(&bad).is_err());
            }
        }
    }
    Ok(())
}

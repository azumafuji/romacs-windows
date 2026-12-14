//! Lowering and storage of compiled functions, call sites and inline bodies.
use super::{
    Code, Engine, Imm, Op, Primitive, Result, Value, Vm, WINDOW, code, lower, prim, sealed,
    visit_code,
};

#[derive(Clone, Copy)]
pub(super) enum EntryTarget {
    None,
    /// A lowered closure function id.
    Lowered(usize),
    /// A site-eligible generated primitive leaf body.
    Leaf(prim::LeafBody),
    /// A legacy primitive's descriptor, at a site that calls one.
    Primitive(&'static crate::prim_call::CallDesc),
}
#[derive(Clone, Copy)]
pub(super) struct EntryCache {
    // Nonzero for a direct call of a closure or primitive its symbol's cell
    // holds (`direct_site_version`), or a closure cached at a generic
    // (`Op::Call`/`Op::MapCall`) site (with TARGET set when remembered through
    // its symbol by `remember_symbol`).
    pub(super) world_version: u64,
    pub(super) target: Value,
    pub(super) simple_arity: usize,
    pub(super) cached: EntryTarget,
}

// A deliberately narrow expression language, not copied IR. Operands contain
// only argument indices or immediate scalars, never an untraced heap Value.
#[derive(Clone, Copy)]
pub(super) enum InlineOperand {
    Argument(usize),
    Immediate(Imm),
}
#[derive(Clone, Copy)]
pub(super) struct InlineBody {
    pub(super) primitive: Option<Primitive>,
    pub(super) left: InlineOperand,
    pub(super) right: InlineOperand,
}

fn inline_primitive(vm: &Vm, slot: usize, argc: usize, sealed: bool) -> Option<Primitive> {
    let target = if sealed { sealed::target(&vm.symbol_names[slot], argc)? } else { vm.slots[slot].function };
    let primitive = prim::legacy(target)?;
    let arity = match primitive {
        Primitive::Inc | Primitive::Dec | Primitive::Null => 1,
        Primitive::Add | Primitive::Sub | Primitive::Mul | Primitive::Less | Primitive::Equal | Primitive::Eq => 2,
        _ => return None,
    };
    (argc == arity && (sealed || !vm.is_macro(slot))).then_some(primitive)
}

// Recognize at most three setup/primitive ops and a return. One pure primitive
// is enough for the call-floor workload. Reject all other effects/regions and
// all intermediate results; this keeps bailout completely side-effect free.
#[cold]
#[inline(never)]
pub(super) fn inline_body(vm: &Vm, function: usize) -> Option<InlineBody> {
    let f = &vm.functions[function];
    if f.pending.is_some() || f.captures != 0 || f.rest || f.required != f.arity || f.code.len() > 8 {
        return None;
    }
    let mut operands = vec![None; f.regs];
    for (n, operand) in operands.iter_mut().take(f.arity).enumerate() {
        *operand = Some(InlineOperand::Argument(n));
    }
    let mut result = None;
    for (index, op) in f.code.iter().enumerate() {
        match *op {
            Op::Const(dst, value) if !matches!(result, Some((reg, _)) if reg == dst) => {
                operands[dst] = Some(InlineOperand::Immediate(Imm::literal(value)?));
            }
            Op::Move(dst, src) => match &mut result {
                Some((reg, _)) if *reg == src => *reg = dst,
                Some((reg, _)) if *reg == dst => return None,
                _ => operands[dst] = operands[src],
            },
            Op::Direct(dst, slot, start, argc)
            | Op::Sealed(dst, slot, start, argc) if result.is_none() => {
                let primitive = inline_primitive(vm, slot, argc, matches!(*op, Op::Sealed(..)))?;
                let body = InlineBody {
                    primitive: Some(primitive),
                    left: operands[start]?,
                    right: if argc == 2 { operands[start + 1]? } else { InlineOperand::Immediate(Imm::NIL) },
                };
                result = Some((dst, body));
                operands[dst] = None;
            }
            Op::Return(src) if index + 1 == f.code.len() => {
                return match result {
                    Some((reg, body)) => (reg == src).then_some(body),
                    None => Some(InlineBody { primitive: None, left: operands[src]?, right: InlineOperand::Immediate(Imm::NIL) }),
                };
            }
            _ => return None,
        }
    }
    None
}

impl InlineBody {
    // No allocation, collection, Lisp call or caller-register write here. Type
    // and overflow misses restart the unchanged generic activation instead of
    // inventing a second numeric/error implementation.
    // Keep numeric fallbacks and their temporary error values outside the
    // dispatch handler, so LLVM can emit a sibling call to the next opcode.
    #[inline(never)]
    /// The body on the call's ARGS, POSITIONED the flag `eq` widens; None,
    /// the generic call, for an argument it does not have.
    pub(super) fn evaluate(&self, args: &[Value], positioned: bool) -> Option<Value> {
        let read = |operand| match operand {
            InlineOperand::Argument(n) => args.get(n).copied(),
            InlineOperand::Immediate(value) => Some(value.get()),
        };
        let x = read(self.left)?;
        let Some(p) = self.primitive else {
            return Some(x);
        };
        let y = read(self.right)?;
        if p == Primitive::Null {
            return Some(if x == Value::NIL {
                Value::TRUE
            } else {
                Value::NIL
            });
        }
        if p == Primitive::Eq {
            return (x == y || !(positioned && crate::symbols::with_pos::may_be_positioned(x, y))).then_some(if x == y { Value::TRUE } else { Value::NIL });
        }
        let a = x.integer_value()?;
        let b = if matches!(p, Primitive::Inc | Primitive::Dec) {
            1
        } else {
            y.integer_value()?
        };
        match p {
            Primitive::Inc | Primitive::Add => {
                a.checked_add(b).and_then(|n| Value::integer(n).ok())
            }
            Primitive::Dec | Primitive::Sub => {
                a.checked_sub(b).and_then(|n| Value::integer(n).ok())
            }
            Primitive::Mul => a.checked_mul(b).and_then(|n| Value::integer(n).ok()),
            Primitive::Less => Some(if a < b { Value::TRUE } else { Value::NIL }),
            Primitive::Equal => Some(if a == b { Value::TRUE } else { Value::NIL }),
            _ => unreachable!("inline recognizer primitive whitelist"),
        }
    }
}
/// Drop function ID's lowering from CODE, its call sites free for reuse.
fn drop_lowering(code: &mut [Code], entries: &mut [EntryCache], inline_bodies: &mut [Option<InlineBody>], free_entries: &mut Vec<usize>, id: usize) {
    if let Some(code) = code.get_mut(id) {
        for inst in std::mem::replace(code, Code::none()).iter() {
            let site = inst.site as usize;
            inline_bodies[site] = None;
            entries[site].world_version = 0;
            entries[site].target = Value::UNBOUND;
            entries[site].cached = EntryTarget::None;
            free_entries.push(site);
        }
    }
}
/// The request entries a continuation of E released (`prims/eval.rs`),
/// freed now: E ran them, and its lowering of each goes first, before an id
/// is free for the next request to reuse.
#[cold]
pub(super) fn release_requests(e: &mut Engine<'_>) {
    while let Some(id) = e.vm.request_code.released.pop() {
        drop_lowering(&mut e.code, &mut e.entries, &mut e.inline_bodies, &mut e.free_entries, id);
        e.vm.release_request_entry(id);
    }
}
/// Private lowering is appended once and GC-forwarded in place. Retain it across externally
/// submitted forms instead of relowering the complete retained world per eval.
/// The call sites a forgotten program keeps room for (`forget_code`).
pub(super) const SPARE_SITES: usize = 1 << 14;
#[derive(Default)]
pub(crate) struct Program {
    pub(super) code: Vec<Code>,
    pub(super) entries: Vec<EntryCache>,
    pub(super) inline_bodies: Vec<Option<InlineBody>>,
    pub(super) free_entries: Vec<usize>,
    // Idle storage is not part of the GC root set: NIL above `dirty`, and
    // all NIL after a collection (`clear_registers`).
    pub(super) registers: Vec<Value>,
    /// How many of `registers`' first slots may still hold what the last run
    /// wrote; NIL above. Untraced, so cleared before every collection
    /// (`clear_registers`): what they hold is valid until then.
    pub(super) dirty: usize,
}
impl Program {
    /// Whether it holds no lowered code: no instruction, whose handlers are
    /// function pointers, and no entry cache, which points into the code.
    pub(crate) fn holds_nothing(&self) -> bool {
        self.code.is_empty() && self.entries.is_empty()
    }
    #[cfg(test)]
    pub(crate) fn code_is_empty(&self) -> bool {
        self.code.iter().all(Code::is_none) && self.entries.len() == self.free_entries.len()
    }
    /// NIL above `dirty`, as idle registers always are; below it, what the
    /// last run left, until the next collection.
    #[cfg(test)]
    pub(crate) fn at_rest(&self) -> bool {
        self.registers[self.dirty.min(self.registers.len())..].iter().all(|&v| v == Value::NIL)
    }
    /// All NIL, as a collection leaves idle registers (`clear_registers`).
    #[cfg(test)]
    pub(crate) fn cleared(&self) -> bool {
        self.dirty == 0 && self.registers.iter().all(|&v| v == Value::NIL)
    }
    /// NIL over the slots the last run left (`dirty`): before a collection,
    /// which does not trace an idle program's registers and may move what
    /// they hold. WHOLE checks all of the file above `dirty`, not a window.
    pub(crate) fn clear_registers(&mut self, whole: bool) {
        let end = self.dirty.min(self.registers.len());
        // Above `dirty` the file holds NIL: a write its run did not count
        // would survive the collection here, stale. Checked over a window
        // in every build (collections are cold), the whole file under verify.
        let to = if whole { self.registers.len() } else { (end + WINDOW).min(self.registers.len()) };
        assert!(self.registers[end..to].iter().all(|&v| v == Value::NIL), "an idle register file holds a value above its run's extent");
        self.registers[..end].fill(Value::NIL);
        self.dirty = 0;
    }
    /// Drop the lowered code an idle program caches; it is lowered again on
    /// first use. The per-site tables keep room for `SPARE_SITES` at most, so a
    /// peak (a nested load's millions of call sites) leaves no capacity
    /// behind, while an ordinary nested run reuses its room; `code` is
    /// bounded by the function count and keeps its own. Nothing points into
    /// it: no engine runs this program.
    pub(crate) fn forget_code(&mut self) {
        self.code.clear();
        self.entries.clear();
        self.entries.shrink_to(SPARE_SITES);
        self.inline_bodies.clear();
        self.inline_bodies.shrink_to(SPARE_SITES);
        self.free_entries.clear();
        self.free_entries.shrink_to(SPARE_SITES);
    }
    pub(crate) fn code_len(&self) -> usize {
        self.code.iter().map(|code| code.len()).sum()
    }
    #[cfg(test)]
    pub(crate) fn sites(&self) -> usize {
        self.entries.len()
    }
    /// Make the entry cache of function ID's first instruction name TARGET,
    /// which no call does when TARGET is a heap entry: whether ID has
    /// lowered code here.
    #[cfg(test)]
    pub(crate) fn plant_entry(&mut self, id: usize, target: Value) -> bool {
        let Some(site) = self.code.get(id).and_then(|code| code.first()).map(|inst| inst.site as usize) else { return false };
        self.entries[site].target = target;
        true
    }
    /// What function ID's lowered code holds, each instruction read on a copy,
    /// and the functions its entry caches enter: for verify's reference
    /// marker (`gc_check.rs`), apart from `trace_function`.
    pub(crate) fn lowered_values(&self, id: usize, value: &mut impl FnMut(Value), function: &mut impl FnMut(usize)) {
        for (inst, cold) in self.code.get(id).into_iter().flat_map(Code::each) {
            let mut copy = *cold;
            copy.visit_values(&mut |v| value(*v));
            let entry = self.entries[inst.site as usize];
            value(entry.target);
            if let EntryTarget::Lowered(callee) = entry.cached {
                function(callee);
            }
        }
    }
    pub(crate) fn trace_function(
        &self,
        id: usize,
        values: &mut Vec<Value>,
        functions: &mut Vec<usize>,
    ) {
        let Some(code) = self.code.get(id) else {
            return;
        };
        for (inst, cold) in code.each() {
            let mut copy = *cold;
            copy.visit_values(&mut |v| values.push(*v));
            let entry = self.entries[inst.site as usize];
            values.push(entry.target);
            if let EntryTarget::Lowered(callee) = entry.cached {
                functions.push(callee);
            }
        }
    }
    pub(crate) fn release_entry(&mut self, id: usize) {
        drop_lowering(&mut self.code, &mut self.entries, &mut self.inline_bodies, &mut self.free_entries, id);
    }
    /// Drop the code of every function MARKS leaves out, its sites free for
    /// reuse: the work follows what died, not what lives. Past half free
    /// the site tables close up, so a peak is not kept and the cost of
    /// closing them amortises over the sites freed.
    pub(crate) fn retire_code(&mut self, marks: &[bool]) {
        for (id, &live) in marks[..self.code.len()].iter().enumerate() {
            // Writing an empty slot would dirty a forked worker's pages.
            if !live && !self.code[id].is_none() {
                self.release_entry(id);
            }
        }
        if self.free_entries.len() > (self.entries.len() - self.free_entries.len()).max(SPARE_SITES) {
            self.close_sites();
        }
    }
    /// Renumber the live sites densely, leaving none free.
    pub(super) fn close_sites(&mut self) {
        let old = std::mem::take(&mut self.entries);
        let old_inline = std::mem::take(&mut self.inline_bodies);
        self.free_entries = Vec::new();
        for site in self.code.iter_mut().flat_map(Code::sites_mut) {
            let entry = old[*site as usize];
            self.inline_bodies.push(old_inline[*site as usize]);
            *site = code::narrow(self.entries.len());
            self.entries.push(entry);
        }
    }
    pub(crate) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        visit_code(&mut self.code, visit);
        for entry in &mut self.entries {
            visit(&mut entry.target);
        }
    }
}

pub(super) fn lower_function(
    vm: &mut Vm,
    code: &mut Vec<Code>,
    entries: &mut Vec<EntryCache>,
    inline_bodies: &mut Vec<Option<InlineBody>>,
    free_entries: &mut Vec<usize>,
    id: usize,
) -> Result<()> {
    // A variable watcher can compile functions while this engine is
    // suspended at a write, with no resize after it.
    if id >= code.len() { code.resize_with(vm.functions.len().max(id + 1), Code::none); }
    if code[id].is_none() {
        vm.materialize_pending_function(id)?;
        let ops = &vm.functions[id].code;
        // One more for the terminator: building the code moves nothing.
        let mut body = Vec::with_capacity(ops.len() + 1);
        body.extend(ops.iter().map(|&op| {
                // Validation installs the typed handlers and wraps a `&rest`
                // reader (`code::validate`).
                let mut inst = lower(vm, op);
                let entry = EntryCache {
                    world_version: 0,
                    target: Value::UNBOUND,
                    simple_arity: usize::MAX,
                    cached: EntryTarget::None,
                };
                if let Some(site) = free_entries.pop() {
                    entries[site] = entry;
                    inline_bodies[site] = None;
                    inst.site = site;
                } else {
                    inst.site = entries.len();
                    entries.push(entry);
                    inline_bodies.push(None);
                }
                inst
            }));
        code[id] = code::validate(&vm.functions[id], body)
            .map_err(|refusal| format!("invalid lowered code in function {id}: {refusal}"))?;
    }
    Ok(())
}

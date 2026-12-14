//! Binder-resolved capture mutability. Registers identify bindings after macro
//! expansion; spelling is never used to connect a parent and a child environment.
use crate::{functions::Functions, names::Names, slots::Slots};
use super::{Arc, Binding, Builder, Form, HashMap, LazyBody, LocalSpecials, Name, NameMap, Node, Op, Result, Vm, optimize};

#[cfg(test)]
thread_local! {
    static INDEX_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Bindings {
    mutated: Vec<bool>,
    children: Vec<Vec<(usize, usize)>>,
    unboxed: Vec<bool>,
    /// A late binding's cell (`Op::BindLate`), which stays a cell: its
    /// contents say whether it forwards to the dynamic value.
    late: Vec<bool>,
}

impl Bindings {
    fn index(code: &[Op], sites: &[Vec<usize>], regs: usize) -> Self {
        #[cfg(test)]
        INDEX_WORK.with(|work| {
            work.set(work.get() + code.len() + regs + sites.iter().map(Vec::len).sum::<usize>());
        });
        let mut index = Self {
            mutated: vec![false; regs],
            children: vec![Vec::new(); regs],
            unboxed: vec![false; regs],
            late: vec![false; regs],
        };
        for &op in code {
            match op {
                Op::WriteCell(reg, _) => index.mutated[reg] = true,
                Op::BindLate(_, reg) | Op::WriteLate(reg, _, _) => {
                    index.mutated[reg] = true;
                    index.late[reg] = true;
                }
                Op::Closure(_, function, site) => {
                    for (capture, &source) in sites[site].iter().enumerate() {
                        index.children[source].push((function, capture));
                    }
                }
                _ => {}
            }
        }
        index
    }

    fn rewrite(&self, code: &mut [Op]) {
        for op in code {
            *op = match *op {
                Op::Cell(reg) if self.unboxed[reg] => Op::Move(reg, reg),
                Op::ReadCell(dest, source) if self.unboxed[source] => Op::Move(dest, source),
                Op::WriteCell(dest, source) if self.unboxed[dest] => Op::Move(dest, source),
                other => other,
            };
        }
    }
}

impl Names {
    /// Generated names already have identity. For ordinary names keep the
    /// slot seen by the retained syntax, without interning unused binders.
    pub(super) fn binder_slots(&self, args: &[Form], names: &[Name]) -> Box<[usize]> {
        args.iter().map(|arg| arg.sym().ok()).chain(names.iter().map(Name::source))
            .map(|name| name.and_then(|s| self.get(s)).copied().unwrap_or(usize::MAX))
            .collect()
    }
}

impl Vm {
    /// Save a body with the exact capture order its closure will supply.
    /// A later expansion may read or write any binding visible here.
    pub(super) fn lambda_source(
        &mut self, args: &[Form], body: &[Node<'_>], names: &[Name],
        outer: &NameMap<Name, Binding>, specials: &LocalSpecials,
    ) -> Result<LazyBody> {
        Ok(LazyBody {
            body: self.node_list_literal(body)?,
            binders: self.names.binder_slots(args, names),
            args: args.to_vec(),
            names: names.to_vec(),
            cells: names.iter().map(|n| outer[n].cell).collect(),
            lates: names.iter().map(|n| outer[n].late).collect(),
            shadows: names.iter().map(|n| outer[n].shadow).collect(),
            local_specials: specials.clone(),
            pending_specials: self.mutator.pending_specials.clone(),
            dynamic_scope: self.mutator.dynamic_scope,
            evaluated: self.mutator.evaluating,
            interpreting: self.mutator.interpreting_source,
            origin: crate::ir::LazyOrigin::Lambda,
        })
    }
}

impl LazyBody {
    /// The datum reader recovers a generated name for an uninterned symbol.
    /// Apply the same change to the binders outside that datum. Keep the
    /// published capture order even when the new names sort differently.
    pub(super) fn source_binders(self: &Arc<Self>, slots: &Slots) -> Arc<Self> {
        let mut result = self.clone();
        for (index, slot) in self.binders.iter().enumerate() {
            if *slot == usize::MAX { continue; }
            let Some(id) = slots.identity(*slot) else { continue };
            let body = Arc::make_mut(&mut result);
            if index < body.args.len() {
                body.args[index] = Form::Generated(id);
            } else {
                body.names[index - body.args.len()] = Name::Generated(id);
            }
            body.binders[index] = usize::MAX;
        }
        result
    }
}

impl Builder {
    /// Capture slots precede the parameters in stable ABI order. A forced
    /// body may have renamed some binders since it published that order.
    pub(super) fn capture_env(&mut self, outer: &NameMap<Name, Binding>, fixed: bool) -> Vec<Name> {
        let mut names: Vec<_> = outer.keys().cloned().collect();
        if fixed { names.sort_by_key(|name| outer[name].reg); } else { names.sort(); }
        for name in &names {
            let reg = self.reg();
            self.env.insert(name.clone(), Binding { reg, ..outer[name] });
        }
        names
    }

    /// The installed children summarize transitive mutations. Descend only
    /// where a shared immutable binding can be unboxed. A late binding's
    /// forwarding state still needs a cell whenever a closure shares it.
    fn classify_bindings(&mut self, functions: &mut Functions) -> Vec<bool> {
        let mut root = Bindings::index(&self.code, &self.sites, self.next);
        for (reg, children) in root.children.iter().enumerate() {
            for &(id, capture) in children {
                root.mutated[reg] |= functions[id].capture_mutations[capture];
            }
        }
        let mut pending = Vec::new();
        for &op in &self.code {
            if let Op::Cell(reg) = op
                && (root.children[reg].is_empty() || (!root.mutated[reg] && !root.late[reg]))
            {
                root.unboxed[reg] = true;
                pending.extend(root.children[reg].iter().copied());
            }
        }
        let mut changed = HashMap::default();
        while let Some((id, reg)) = pending.pop() {
            let index = changed.entry(id).or_insert_with(|| {
                let f = &functions[id];
                Bindings::index(&f.code, &f.sites, f.regs)
            });
            if !index.unboxed[reg] {
                index.unboxed[reg] = true;
                pending.extend(index.children[reg].iter().copied());
            }
        }
        root.rewrite(&mut self.code);
        for (id, index) in changed {
            let f = Arc::make_mut(functions.change(id));
            index.rewrite(&mut f.code);
            f.code = optimize(std::mem::take(&mut f.code), &f.sites, f.regs);
        }
        root.mutated
    }

    /// A nested closure's site supplies its transitive free variables.
    fn map_registers(&mut self, mut map: impl FnMut(usize) -> usize) {
        for op in &mut self.code {
            op.map_registers(&mut map);
        }
        for reg in self.sites.iter_mut().flatten() {
            *reg = map(*reg);
        }
    }

    /// Drop unused captures from the frame prefix, remapping operands and
    /// the mutation summary together. A retained source may use every slot.
    pub(super) fn finish_captures(
        &mut self, functions: &mut Functions, names: Vec<Name>, keep: bool,
    ) -> (Vec<Name>, Vec<bool>) {
        let mutations = self.classify_bindings(functions);
        let count = names.len();
        if keep || count == 0 { return (names, vec![true; count]); }
        let mut used = vec![false; count];
        self.map_registers(|reg| {
            if reg < count { used[reg] = true; }
            reg
        });
        let retained = used.iter().filter(|&&live| live).count();
        let removed = count - retained;
        if removed == 0 { return (names, mutations[..count].to_vec()); }
        let mut remap = Vec::with_capacity(count);
        let mut captures = Vec::with_capacity(retained);
        let mut writes = Vec::with_capacity(retained);
        for ((name, live), mutated) in names.into_iter().zip(used).zip(mutations) {
            remap.push(captures.len());
            if live {
                captures.push(name);
                writes.push(mutated);
            }
        }
        self.map_registers(|reg| if reg < count { remap[reg] } else { reg - removed });
        self.next -= removed;
        (captures, writes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_index_work_scales_linearly_in_lambda_depth() {
        let mut previous = None;
        for depth in [5, 10, 20, 40, 80] {
            let mut source = "x".to_owned();
            for _ in 0..depth {
                source = format!("(funcall (lambda () {source}))");
            }
            let source = format!("(let ((x 7)) {source})");
            let mut vm = Vm::new();
            INDEX_WORK.with(|work| work.set(0));
            let entry = vm.compile_source(&source).unwrap();
            let work = INDEX_WORK.with(std::cell::Cell::get);
            assert_eq!(vm.execute_raw(entry).unwrap().as_integer().unwrap(), 7);
            if let Some(prior) = previous {
                assert!(
                    work <= 2 * prior,
                    "depth {depth}: index work {work} exceeds twice {prior}"
                );
            }
            previous = Some(work);
        }
    }
}

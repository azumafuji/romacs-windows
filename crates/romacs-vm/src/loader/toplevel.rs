//! Walk one top-level form in evaluation order. Expand only the head,
//! then visit a progn one child at a time. A child may define the macro
//! used by the next one, or change the list itself.
use super::{Gc, Known, Mx, Out, Result, RootFrame, Value, Vm, eval_depth, run_form};

/// A top-level form, the Lisp value rooted at a frame's slot; its expansion
/// replaces it there. Converted to the compiler's `Form` once, when it is
/// neither a macro call nor a `progn` (`compile_form`).
type TopForm<'f> = (&'f RootFrame, usize);

/// A progn still being evaluated. Slots are the current tail, its
/// expanded child, and the tortoise for circular-list detection.
struct Children {
    frame: RootFrame,
    steps: usize,
    source: bool,
    depth: usize,
    scope: usize,
}

/// A head expansion opens another scope on the same form. Closing the
/// original scope closes all the expansions above it as well.
#[derive(Default)]
pub(super) struct Cursor {
    parents: Vec<Children>,
    scope: Option<usize>,
    declaration: Option<String>,
}

pub(super) fn eval_toplevel<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, form: TopForm<'_>, source: bool, out: Out<'_>) -> Result<()> {
    let mut cursor = Cursor::default();
    let mut next = cursor.descend(m, gc.by_ref(), form, source, out);
    while let Ok(Some(entry)) = next {
        next = run_form(m, gc.by_ref(), entry, out)
            .and_then(|()| cursor.advance(m, gc.by_ref(), form, out));
    }
    cursor.close(m);
    next.map(drop)
}

impl Cursor {
    /// Find the next request, skipping empty progns. OUT holds nil for an
    /// empty progn and otherwise the value of its last child.
    pub(super) fn descend<'b>(&mut self, m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, root: TopForm<'_>, mut source: bool, out: Out<'_>) -> Result<Option<usize>> {
        let mut depth = self.parents.last().map_or(0, |p| p.depth + 1);
        loop {
            let form = self.parents.last().map_or(root, |p| (&p.frame, 1));
            let scope = m.leaf((), |vm, ()| vm.macro_record.open_toplevel(vm.mutator.expanding.len()));
            self.scope.get_or_insert(scope);
            if depth >= 128 || !eval_depth::native_stack_room() {
                return Err("top-level macro expansion limit exceeded".into());
            }
            if expand(m, gc.by_ref(), form, source)? {
                source = false;
                depth += 1;
                continue;
            }
            let (children, declared) = m.leaf((form, out), Vm::top_children)?;
            let Some(frame) = children else {
                self.declaration = declared;
                return compile_form(m, gc.by_ref(), form).map(Some);
            };
            let scope = self.scope.take().unwrap_or(scope);
            self.parents.push(Children { frame, steps: 0, source, depth, scope });
            let Some(parent) = self.next_child(m)? else { return Ok(None) };
            source = parent.source;
            depth = parent.depth + 1;
        }
    }

    pub(super) fn advance<'b>(&mut self, m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, root: TopForm<'_>, out: Out<'_>) -> Result<Option<usize>> {
        if let Some(name) = self.declaration.take()
            && let Some((dynvars, declared)) = m.leaf(name.as_str(), Vm::declared_file_special)?
        {
            let written = crate::threaded::write_from(m, gc.by_ref(), dynvars, &declared, 0);
            m.leaf(declared, Vm::drop_frame);
            written?;
        }
        if let Some(scope) = self.scope.take() { m.leaf(scope, |vm, scope| vm.macro_record.close(scope)); }
        let Some(parent) = self.next_child(m)? else { return Ok(None) };
        let source = parent.source;
        self.descend(m, gc, root, source, out)
    }

    fn next_child(&mut self, m: &mut Mx<'_, '_, Vm>) -> Result<Option<&Children>> {
        while let Some(parent) = self.parents.last_mut() {
            if m.leaf((&parent.frame, parent.steps), Vm::top_child)? {
                parent.steps += 1;
                return Ok(self.parents.last());
            }
            self.leave_parent(m);
        }
        Ok(None)
    }

    fn leave_parent(&mut self, m: &mut Mx<'_, '_, Vm>) {
        if let Some(parent) = self.parents.pop() {
            m.leaf((parent.frame, parent.scope), |vm, (frame, scope)| {
                vm.drop_frame(frame);
                vm.macro_record.close(scope);
            });
        }
    }

    pub(super) fn close(mut self, m: &mut Mx<'_, '_, Vm>) {
        if let Some(scope) = self.scope { m.leaf(scope, |vm, scope| vm.macro_record.close(scope)); }
        while !self.parents.is_empty() { self.leave_parent(m); }
    }
}

impl Vm {
    /// Split a progn into rooted children, or report a file-local defvar
    /// declaration for the compiler. Compare the head by symbol identity.
    fn top_children(&mut self, ((frame, i), out): (TopForm<'_>, Out<'_>)) -> Result<(Option<RootFrame>, Option<String>)> {
        let Ok((head, args)) = self.cons_pair(self.rooted(frame, i)) else { return Ok((None, None)) };
        let tail = if head == self.known_symbol(Known::Progn) {
            args
        } else if head == self.known_symbol(Known::Prog2) {
            // Bootstrap prog2 expands to (progn A (prog1 B ...)).
            // A dotted call compiles as written.
            let Some(items) = self.conses().proper_list(args) else { return Ok((None, None)) };
            if items.len() < 2 { return Err("prog2 has too few arguments".into()); }
            let (first, rest) = self.cons_pair(args)?;
            let prog1 = self.known_symbol(Known::Prog1);
            let rest = self.alloc_cons(prog1, rest);
            let tail = self.alloc_cons(rest, Value::NIL);
            self.alloc_cons(first, tail)
        } else {
            if head == self.known_symbol(Known::Defvar)
                && let Ok((name, Value::NIL)) = self.cons_pair(args)
                && name != Value::NIL
                && name != Value::TRUE
                && let Some(slot) = name.index_if(7).and_then(|slot| slot.checked_sub(1))
                && self.slots.identity(slot).is_none()
            {
                return Ok((None, Some(self.symbol_names[slot].clone())));
            }
            return Ok((None, None));
        };
        self.set_rooted(out.0, out.1, Value::NIL);
        Ok((Some(self.root_frame(&[tail, Value::NIL, tail])), None))
    }

    fn top_child(&mut self, (frame, steps): (&RootFrame, usize)) -> Result<bool> {
        if steps > 0 {
            let tail = self.cons_pair(self.rooted(frame, 0)).map_or(Value::NIL, |(_, tail)| tail);
            self.set_rooted(frame, 0, tail);
            if steps % 2 == 0 {
                let tortoise = self.cons_pair(self.rooted(frame, 2)).map_or(Value::NIL, |(_, tail)| tail);
                self.set_rooted(frame, 2, tortoise);
            }
            if tail != Value::NIL && tail == self.rooted(frame, 2) {
                return Err("circular source list".into());
            }
        }
        let Ok((child, _)) = self.cons_pair(self.rooted(frame, 0)) else { return Ok(false) };
        self.set_rooted(frame, 1, child);
        Ok(true)
    }
}

fn expand<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, form: TopForm<'_>, source: bool) -> Result<bool> {
    // These are per-compilation dependency collectors, not a lifetime expansion
    // budget across sibling top-level forms.
    let mark = m.leaf((), |vm, ()| {
        vm.macro_record.expansions = 0;
        if let Some(names) = &mut vm.mutator.expanded_symbols {
            names.clear();
        }
        vm.mutator.propagated_escape = None;
        vm.macro_record.set_heading(true);
        vm.enter_load_expansion()
    });
    let expanded = crate::threaded::expand_toplevel(m, gc.by_ref(), form, source);
    m.leaf(mark, |vm, mark| {
        vm.macro_record.set_heading(false);
        vm.leave_load_expansion(mark);
    });
    expanded.map_err(|error| m.leaf(error, Vm::eager_expansion_failure))
}

fn compile_form<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, form: TopForm<'_>) -> Result<usize> {
    let mark = m.leaf((), |vm, ()| {
        vm.mutator.seed_file_specials = true;
        vm.mutator.file_level_request = true;
        vm.enter_load_expansion()
    });
    let compiled = crate::threaded::compile_rooted(m, gc.by_ref(), form);
    m.leaf(mark, |vm, mark| {
        vm.leave_load_expansion(mark);
        vm.mutator.seed_file_specials = false;
        vm.mutator.file_level_request = false;
    });
    compiled.map_err(|error| m.leaf(error, Vm::eager_expansion_failure))
}

/// A walk between calls. A VM can move between host turns, so only
/// continuation registers keep its Lisp data across a request.
pub(crate) struct Paused {
    parents: Vec<(usize, bool, usize, usize)>,
    scope: Option<usize>,
    declaration: Option<String>,
    pub(crate) entry: usize,
    pub(crate) argc: usize,
    pub(crate) file: Option<Box<super::forms::Pending>>,
}

impl Paused {
    pub(crate) fn queue_mark(&self) -> Option<usize> { self.file.as_ref()?.queue.map(super::forms::Queue::mark) }
}

impl Cursor {
    pub(super) fn save(self, m: &mut Mx<'_, '_, Vm>, args: &RootFrame, arity: usize, entry: usize, extra: Option<Out<'_>>) -> RootFrame {
        let (frames, parents): (Vec<_>, Vec<_>) = self.parents.into_iter().map(|p| {
            (p.frame, (p.steps, p.source, p.depth, p.scope))
        }).unzip();
        let data = (parents, self.scope, self.declaration, entry);
        m.leaf((args, (arity, extra), frames, data), |vm, (args, (arity, extra), frames, (parents, scope, declaration, entry))| {
            let mut saved = vm.rooted_values(args)[..arity].to_vec();
            for frame in &frames { saved.extend_from_slice(vm.rooted_values(frame)); }
            if let Some((frame, i)) = extra { saved.push(vm.rooted(frame, i)); }
            for frame in frames.into_iter().rev() { vm.drop_frame(frame); }
            vm.mutator_rest.walks.push(Paused { parents, scope, declaration, entry, argc: arity, file: None });
            vm.root_frame(&saved)
        })
    }

    pub(super) fn restore(m: &mut Mx<'_, '_, Vm>, args: &RootFrame) -> Result<Self> {
        let (frames, scope, declaration) = m.leaf(args, |vm, args| {
            let walk = vm.mutator_rest.walks.pop().ok_or("missing top-level walk".to_owned())?;
            let frames = walk.parents.into_iter().enumerate().map(|(i, meta)| {
                let at = walk.argc + i * 3;
                let values = [vm.rooted(args, at), vm.rooted(args, at + 1), vm.rooted(args, at + 2)];
                (vm.root_frame(&values), meta)
            }).collect::<Vec<_>>();
            Ok::<_, String>((frames, walk.scope, walk.declaration))
        })?;
        let parents = frames.into_iter().map(|(frame, (steps, source, depth, scope))| {
            Children { frame, steps, source, depth, scope }
        }).collect();
        Ok(Self { parents, scope, declaration })
    }
}

/// One collecting lend, up to the next top-level request or the end of
/// this form. A failed request closes the same scopes as a failed expansion.
pub(crate) fn prepare<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, args: &RootFrame, out: Out<'_>, resume: Option<bool>) -> Result<Option<(usize, RootFrame)>> {
    let mut cursor = if resume.is_some() {
        Cursor::restore(m, args)?
    } else {
        m.leaf(args, Vm::enter_toplevel_form)?;
        Cursor::default()
    };
    let next = match resume {
        None => cursor.descend(m, gc, (args, 0), false, out),
        Some(false) => cursor.advance(m, gc, (args, 0), out),
        Some(true) => Ok(None),
    };
    if let Ok(Some(entry)) = next {
        return Ok(Some((entry, cursor.save(m, args, 3, entry, None))));
    }
    cursor.close(m);
    m.leaf((args, out), Vm::leave_toplevel_form);
    next.map(|_| None)
}

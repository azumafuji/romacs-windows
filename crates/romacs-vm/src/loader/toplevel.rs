//! Walk one top-level form in evaluation order. Expand only the head,
//! then visit a progn one child at a time. A child may define the macro
//! used by the next one, or change the list itself.
use super::{Gc, Known, Mx, Out, Result, RootFrame, Value, Vm, eval_depth, finished_form};
use crate::source_cache::Expanded;

/// A top-level form, the Lisp value rooted at a frame's slot; its expansion
/// replaces it there. Converted to the compiler's `Form` once, when it is
/// neither a macro call nor a `progn` (`compile_form`).
type TopForm<'f> = (&'f RootFrame, usize);
/// What a top-level form with no expansion is, by its head's identity (an
/// uninterned `progn` is no `progn`), as `Vm::top_shape` answers:
/// `(progn ...)`, each child a top-level form;
const TOP_PROGN: u8 = 1;
/// `(prog2 A B ...)` before subr.el defines `prog2`: A, then `(prog1 B ...)`;
const TOP_PROG2: u8 = 2;
/// `(defvar NAME)`, NAME special in the rest of the file; else a plain form.
const TOP_DECLARATION: u8 = 3;
const TOP_OTHER: u8 = 0;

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
    /// Whether an expander runs as the walk's own step (`Request::Expand`).
    steps: bool,
    /// The expansion that step runs: its depth, whether it signalled, and
    /// the form's source flag when it loaded the head's macro instead.
    expansion: Option<Expansion>,
}

struct Expansion {
    depth: usize,
    failed: bool,
    load: Option<bool>,
    context: Option<(String, bool)>,
}

/// What a walk asks its caller to run next: a compiled request's entry,
/// or, in a stepping walk, a macro's expander on the form's arguments,
/// rooted as `[EXPANDER ARG...]`, whose value is the form's expansion.
/// With LOAD, the call is the head's macro autoload, and the form, kept
/// unexpanded, is retried with LOAD's source flag once it has run.
pub(super) enum Request {
    Run(usize),
    Expand { call: RootFrame, depth: usize, load: Option<bool> },
}

pub(super) fn eval_toplevel<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, form: TopForm<'_>, source: bool, out: Out<'_>) -> Result<()> {
    let mut cursor = Cursor::default();
    let mut next = cursor.descend(m, gc.by_ref(), form, source, out);
    while let Ok(Some(Request::Run(entry))) = next {
        m.leaf((), |vm, ()| vm.mutator.propagate_next |= vm.loader.propagate != 0);
        next = crate::threaded::run_function(m, gc.by_ref(), entry, (entry, out), finished_form)
            .and_then(|()| cursor.advance(m, gc.by_ref(), form, out));
    }
    assert!(!matches!(next, Ok(Some(Request::Expand { .. }))), "a native walk runs its expanders");
    cursor.close(m);
    next.map(drop)
}

impl Cursor {
    /// Find the next request, skipping empty progns. OUT holds nil for an
    /// empty progn and otherwise the value of its last child.
    pub(super) fn descend<'b>(&mut self, m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, root: TopForm<'_>, source: bool, out: Out<'_>) -> Result<Option<Request>> {
        let depth = self.parents.last().map_or(0, |p| p.depth + 1);
        self.descend_from(m, gc, root, (source, depth, false), out)
    }

    /// LOADED when the form's head has just loaded its macro, which the
    /// first expansion then looks up without loading it again.
    fn descend_from<'b>(&mut self, m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, root: TopForm<'_>, (mut source, mut depth, mut loaded): (bool, usize, bool), out: Out<'_>) -> Result<Option<Request>> {
        loop {
            let form = self.parents.last().map_or(root, |p| (&p.frame, 1));
            let scope = m.leaf((), |vm, ()| vm.open_toplevel_scope());
            self.scope.get_or_insert(scope);
            if depth >= 128 || !eval_depth::native_stack_room() {
                return Err("top-level macro expansion limit exceeded".into());
            }
            match expand(m, gc.by_ref(), form, source, (self.steps, std::mem::take(&mut loaded)))? {
                Expanded::No => {}
                Expanded::InPlace => {
                    source = false;
                    depth += 1;
                    continue;
                }
                Expanded::Call(call) => return Ok(Some(Request::Expand { call, depth, load: None })),
                Expanded::Load(call) => return Ok(Some(Request::Expand { call, depth, load: Some(source) })),
            }
            let (shape, declared) = m.leaf(form, Vm::top_shape)?;
            if !matches!(shape, TOP_PROGN | TOP_PROG2) {
                self.declaration = declared;
                return compile_form(m, gc.by_ref(), form).map(|entry| Some(Request::Run(entry)));
            }
            m.leaf(out, |vm, out| vm.set_rooted(out.0, out.1, Value::NIL));
            let frame = m.leaf((form, shape), Vm::top_children)?;
            let scope = self.scope.take().unwrap_or(scope);
            self.parents.push(Children { frame, steps: 0, source, depth, scope });
            let Some(parent) = self.next_child(m)? else { return Ok(None) };
            source = parent.source;
            depth = parent.depth + 1;
        }
    }

    pub(super) fn advance<'b>(&mut self, m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, root: TopForm<'_>, out: Out<'_>) -> Result<Option<Request>> {
        if let Some(expansion) = self.expansion.take() {
            return self.expanded(m, gc, root, expansion, out);
        }
        if let Some(name) = self.declaration.take()
            && let Some((dynvars, declared)) = m.leaf(name.as_str(), Vm::declared_file_special)?
        {
            let written = crate::threaded::write_from(m, gc.by_ref(), dynvars, &declared, 0);
            m.leaf(declared, Vm::drop_frame);
            written?;
        }
        if let Some(scope) = self.scope.take() { m.leaf(scope, Vm::close_scope); }
        let Some(parent) = self.next_child(m)? else { return Ok(None) };
        let source = parent.source;
        self.descend(m, gc, root, source, out)
    }

    /// After the expander's step, its value or caught `(CONDITION . DATA)`
    /// in OUT: the form replaced by its expansion is walked one level
    /// deeper, or the walk fails as a native expansion's would. After a
    /// macro load's step, the form is walked again where it was.
    fn expanded<'b>(&mut self, m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, root: TopForm<'_>, Expansion { depth, failed, load, context }: Expansion, out: Out<'_>) -> Result<Option<Request>> {
        let form = self.parents.last().map_or(root, |p| (&p.frame, 1));
        if let Some(source) = load {
            if let Err(error) = m.leaf((form, out, failed), Vm::macro_loaded) {
                return Err(match context {
                    Some((site, true)) => format!("{site}: {error}"),
                    Some((message, false)) => message,
                    None => error,
                });
            }
            return self.descend_from(m, gc, root, (source, depth, true), out);
        }
        let replaced = m.leaf((form, out, failed), |vm, ((frame, i), (outs, at), failed)| {
            let value = vm.rooted(outs, at);
            if failed { return Err(vm.caught_expansion(value)); }
            vm.collect_expanded(value)?;
            vm.set_rooted(frame, i, value);
            Ok(())
        });
        replaced.map_err(|error| m.leaf(error, Vm::eager_expansion_failure))?;
        self.descend_from(m, gc, root, (false, depth + 1, false), out)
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
            m.leaf(parent.frame, Vm::drop_frame);
            m.leaf(parent.scope, Vm::close_scope);
        }
    }

    pub(super) fn close(mut self, m: &mut Mx<'_, '_, Vm>) {
        if let Some(scope) = self.scope { m.leaf(scope, Vm::close_scope); }
        while !self.parents.is_empty() { self.leave_parent(m); }
    }
}

impl Vm {
    fn top_children(&mut self, ((frame, i), shape): (TopForm<'_>, u8)) -> Result<RootFrame> {
        let (_, args) = self.cons_pair(self.rooted(frame, i))?;
        let tail = if shape == TOP_PROG2 {
            // Bootstrap prog2 expands to (progn A (prog1 B ...)).
            let (first, rest) = self.cons_pair(args)?;
            let prog1 = self.known_symbol(Known::Prog1);
            let rest = self.alloc_cons(prog1, rest);
            let tail = self.alloc_cons(rest, Value::NIL);
            self.alloc_cons(first, tail)
        } else { args };
        Ok(self.root_frame(&[tail, Value::NIL, tail]))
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

fn expand<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, form: TopForm<'_>, source: bool, steps: (bool, bool)) -> Result<Expanded> {
    // These are per-compilation dependency collectors, not a lifetime expansion
    // budget across sibling top-level forms.
    let mark = m.leaf((), |vm, ()| {
        vm.macro_record.expansions = 0;
        if let Some(names) = &mut vm.mutator.expanded_symbols {
            names.clear();
        }
        vm.mutator.propagated_escape = None;
        vm.set_heading(true);
        vm.enter_load_expansion()
    });
    let expanded = crate::threaded::expand_toplevel(m, gc.by_ref(), form, source, steps);
    // A stepped expander runs with the heading on, its handler the step's
    // guard; the walk turns it off as it resumes (`Cursor::restore`).
    let calling = matches!(expanded, Ok(Expanded::Call(_) | Expanded::Load(_)));
    m.leaf((mark, calling), |vm, (mark, calling)| {
        if !calling { vm.set_heading(false); }
        vm.leave_load_expansion(mark);
    });
    expanded.map_err(|error| m.leaf(error, Vm::eager_expansion_failure))
}

impl Vm {
    /// A stepped expander's signal, `(CONDITION . DATA)` as its guard
    /// caught it: pending again, for `eager_expansion_failure`, and its
    /// text as a native expansion reports it (`Vm::run_expander`).
    fn caught_expansion(&mut self, caught: Value) -> String {
        let (condition, data) = self.cons_pair(caught).unwrap_or((caught, Value::NIL));
        self.mutator.propagated_escape = Some(crate::threaded::Escape::Signal(condition, data));
        self.condition_text(condition, data)
    }

    /// A stepped macro load's end: a signal it CAUGHT fails the walk as the
    /// native load's does, its condition as text, structured no longer
    /// (`Vm::call_macro`); otherwise captures through the form's head read
    /// its cells again for the retry.
    fn macro_loaded(&mut self, ((frame, i), (outs, at), caught): (TopForm<'_>, Out<'_>, bool)) -> Result<()> {
        if caught {
            let caught = self.rooted(outs, at);
            let (condition, data) = self.cons_pair(caught).unwrap_or((caught, Value::NIL));
            self.mutator.propagated_escape = None;
            return Err(self.condition_text(condition, data));
        }
        if let Ok((head, _)) = self.cons_pair(self.rooted(frame, i)) { self.refresh_macro_captures(head); }
        Ok(())
    }
}

impl Vm {
    /// FORM's shape at the top level (`TOP_PROGN` ...), with the name a
    /// declaration declares.
    fn top_shape(&mut self, (frame, i): TopForm<'_>) -> Result<(u8, Option<String>)> {
        let form = self.rooted(frame, i);
        let Ok((head, args)) = self.cons_pair(form) else { return Ok((TOP_OTHER, None)) };
        if head == self.known_symbol(Known::Progn) {
            return Ok((TOP_PROGN, None));
        }
        if head == self.known_symbol(Known::Prog2) {
            // Only a proper call with two forms or more splits; fewer is the
            // special form's own error, a dotted one compiles as written.
            return match self.proper_list(args).map(|items| items.len()) {
                Some(n) if n >= 2 => Ok((TOP_PROG2, None)),
                Some(_) => Err("prog2 has too few arguments".into()),
                None => Ok((TOP_OTHER, None)),
            };
        }
        if head == self.known_symbol(Known::Defvar)
            && let Ok((name, Value::NIL)) = self.cons_pair(args)
            && name != Value::NIL
            && name != Value::TRUE
            && let Some(slot) = name.index_if(7).and_then(|slot| slot.checked_sub(1))
            && self.slots.identity(slot).is_none()
        {
            return Ok((TOP_DECLARATION, Some(self.symbol_names[slot].clone())));
        }
        Ok((TOP_OTHER, None))
    }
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
    pub(crate) request: SavedRequest,
    pub(super) autoload_error: Option<(String, bool)>,
    pub(crate) argc: usize,
    pub(crate) file: Option<Box<super::forms::Pending>>,
}

/// A compiled form releases its request code on return. An expander
/// instead resumes the walk at its expansion depth.
#[derive(Clone, Copy)]
pub(crate) enum SavedRequest {
    Run(usize),
    Expand { at: usize, depth: usize, failed: bool, load: Option<bool> },
}

impl Paused {
    pub(crate) fn queue_mark(&self) -> Option<usize> { self.file.as_ref()?.queue.map(super::forms::Queue::mark) }

    /// Where an expander step's `[EXPANDER ARG...]` starts in the saved
    /// values: their end, should the step be refused before it ran.
    pub(crate) fn expander_at(&self) -> Option<usize> {
        match self.request { SavedRequest::Expand { at, .. } => Some(at), SavedRequest::Run(_) => None }
    }
}

impl Cursor {
    /// A step-driven walk's: its expanders run as steps where its turn may
    /// park, and natively elsewhere, where a step would only block in place.
    pub(super) fn stepping(m: &mut Mx<'_, '_, Vm>) -> Self {
        Self { steps: m.leaf((), |vm, ()| vm.may_park()), ..Self::default() }
    }

    /// The walk's state in the VM and its Lisp data in the frame returned,
    /// the expander's call last: ARGS' first ARITY values, the progn tails,
    /// EXTRA, then `[EXPANDER ARG...]`.
    pub(super) fn save(self, m: &mut Mx<'_, '_, Vm>, args: &RootFrame, arity: usize, request: Request, extra: Option<(&RootFrame, usize, usize)>) -> RootFrame {
        let (frames, parents): (Vec<_>, Vec<_>) = self.parents.into_iter().map(|p| {
            (p.frame, (p.steps, p.source, p.depth, p.scope))
        }).unzip();
        let request = match request {
            Request::Run(entry) => Ok(entry),
            Request::Expand { call, depth, load } => Err((call, depth, load)),
        };
        let data = (parents, self.scope, self.declaration, request);
        m.leaf((args, (arity, extra), frames, data), |vm, (args, (arity, extra), frames, (parents, scope, declaration, request))| {
            let mut saved = vm.rooted_values(args)[..arity].to_vec();
            for frame in &frames { saved.extend_from_slice(vm.rooted_values(frame)); }
            if let Some((frame, first, end)) = extra { saved.extend_from_slice(&vm.rooted_values(frame)[first..end]); }
            let request = match request {
                Ok(entry) => SavedRequest::Run(entry),
                Err((call, depth, load)) => {
                    let at = saved.len();
                    saved.extend_from_slice(vm.rooted_values(&call));
                    vm.drop_frame(call);
                    SavedRequest::Expand { at, depth, failed: false, load }
                }
            };
            for frame in frames.into_iter().rev() { vm.drop_frame(frame); }
            vm.mutator_rest.walks.push(Paused { parents, scope, declaration, request, argc: arity, file: None, autoload_error: None });
            vm.root_frame(&saved)
        })
    }

    /// The walk `save` left, ARGS its saved values up to the expander's
    /// call. An expander's step is over, however it ended: its macro is no
    /// longer expanding and the form's heading is off. A macro load's step
    /// expanded nothing.
    pub(super) fn restore(m: &mut Mx<'_, '_, Vm>, args: &RootFrame) -> Result<Self> {
        let (frames, scope, declaration, (expansion, steps)) = m.leaf(args, |vm, args| {
            let walk = vm.mutator_rest.walks.pop().ok_or("missing top-level walk".to_owned())?;
            let expansion = match walk.request {
                SavedRequest::Run(_) => None,
                SavedRequest::Expand { depth, failed, load, .. } => {
                    if load.is_none() { vm.mutator.expanding.pop(); }
                    vm.set_heading(false);
                    Some((depth, failed, load, walk.autoload_error))
                }
            };
            let frames = walk.parents.into_iter().enumerate().map(|(i, meta)| {
                let at = walk.argc + i * 3;
                let values = [vm.rooted(args, at), vm.rooted(args, at + 1), vm.rooted(args, at + 2)];
                (vm.root_frame(&values), meta)
            }).collect::<Vec<_>>();
            Ok::<_, String>((frames, walk.scope, walk.declaration, (expansion, vm.may_park())))
        })?;
        let parents = frames.into_iter().map(|(frame, (steps, source, depth, scope))| {
            Children { frame, steps, source, depth, scope }
        }).collect();
        let expansion = expansion.map(|(depth, failed, load, context)| Expansion { depth, failed, load, context });
        Ok(Self { parents, scope, declaration, steps, expansion })
    }
}

/// One collecting lend, up to the next top-level request or the end of
/// this form. A failed request closes the same scopes as a failed expansion.
pub(crate) fn prepare<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, args: &RootFrame, out: Out<'_>, resume: Option<bool>) -> Result<Option<RootFrame>> {
    let mut cursor = if resume.is_some() {
        Cursor::restore(m, args)?
    } else {
        m.leaf(args, Vm::enter_toplevel_form)?;
        Cursor::stepping(m)
    };
    let next = match resume {
        None => cursor.descend(m, gc, (args, 0), false, out),
        Some(false) => cursor.advance(m, gc, (args, 0), out),
        Some(true) => Ok(None),
    };
    if let Ok(Some(request)) = next {
        return Ok(Some(cursor.save(m, args, 3, request, None)));
    }
    cursor.close(m);
    m.leaf((args, out), Vm::leave_toplevel_form);
    next.map(|_| None)
}

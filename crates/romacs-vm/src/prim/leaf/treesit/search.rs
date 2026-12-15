//! Thing predicates and resumable cursor walks for searches and sparse trees.
use super::{Fault, Kind, Leaf, Next, R, RECURSION_LIMIT, RefCell, Value, native, ts};

/// A thing predicate's verdict on a node, or the function it must call
/// first (guarded when GNU checks the call left the tree alone).
enum Thing {
    Yes,
    No,
    Call { f: Value, guarded: bool },
}

// The task values of a walk.
const WALK_PARSER: usize = 0;
const WALK_PREDICATE: usize = 1;
const WALK_PROCESS: usize = 2;
const WALK_PENDING: usize = 3;
/// A sparse tree's root cons, then each level's parent cons.
const WALK_PARENTS: usize = 4;

impl Leaf<'_> {
    fn ts_walk(&self, task: Value) -> std::cell::RefMut<'_, ts::Walk> {
        std::cell::RefMut::map(self.ts_task(task).state.borrow_mut(), |s| match s {
            ts::TaskState::Walk(w) => w,
            ts::TaskState::Capture(_) => unreachable!("a walk task"),
        })
    }
    /// `treesit_traverse_get_predicate`: THING's definition for LANGUAGE in
    /// `treesit-thing-settings`, or nil.
    fn ts_thing_definition(&mut self, thing: Value, language: Value) -> R<Value> {
        let settings = self.variable_or_nil("treesit-thing-settings")?;
        let Some(entry) = self.ts_assq(language, settings)? else { return Ok(Value::NIL) };
        let definitions = self.pair(entry).map_or(Value::NIL, |(_, d)| d);
        let Some(entry) = self.ts_assq(thing, definitions)? else { return Ok(Value::NIL) };
        Ok(self.pair(entry).and_then(|(_, rest)| self.pair(rest)).map_or(Value::NIL, |(pred, _)| pred))
    }
    fn ts_thing_symbol(&mut self, pred: Value) -> R<bool> {
        let property = self.intern("treesit-thing-symbol");
        Ok(self.kind(pred) == Kind::Symbol && self.symbol_property(pred, property)? != Value::NIL)
    }
    /// A function predicate: a function, unless a symbol marked as a thing.
    fn ts_function_pred(&mut self, pred: Value) -> R<bool> {
        Ok(crate::prim::prims::vars::function_p(self, pred)? && !self.ts_thing_symbol(pred)?)
    }
    /// `treesit_traverse_validate_predicate`: the condition and data of what
    /// is wrong with PRED, if anything.
    fn ts_validate(&mut self, pred: Value, language: Value, level: usize) -> R<Option<(&'static str, Value)>> {
        let invalid = |cx: &mut Self, message: &str, pred: Option<Value>| {
            let mut data = vec![cx.string(message)];
            data.extend(pred);
            Some(("treesit-invalid-predicate", cx.list(&data)))
        };
        if level > 99 {
            return Ok(invalid(self, "Predicate recursion level exceeded: it must not exceed 100 levels", None));
        }
        if self.is_string(pred) || self.ts_function_pred(pred)? {
            return Ok(None);
        }
        if self.kind(pred) == Kind::Symbol {
            let name = self.symbol_name(pred)?;
            if name == "named" || name == "anonymous" { return Ok(None); }
            let definition = self.ts_thing_definition(pred, language)?;
            if definition == Value::NIL {
                let data = [self.string("Cannot find the definition of the predicate in `treesit-thing-settings'"), pred];
                return Ok(Some(("treesit-predicate-not-found", self.list(&data))));
            }
            return self.ts_validate(definition, language, level + 1);
        }
        if let Some((car, cdr)) = self.pair(pred) {
            let head = (self.kind(car) == Kind::Symbol).then(|| self.symbol_name(car)).transpose()?;
            match head.as_deref() {
                Some("not") => {
                    let Some((inner, rest)) = self.pair(cdr) else { return Ok(invalid(self, "Invalid `not' predicate", Some(pred))) };
                    if rest != Value::NIL { return Ok(invalid(self, "`not' can only have one argument", Some(pred))); }
                    return self.ts_validate(inner, language, level + 1);
                }
                Some("or" | "and") => {
                    if self.pair(cdr).is_none() {
                        return Ok(invalid(self, "`or' or `and' must have a list of patterns as arguments ", Some(pred)));
                    }
                    let (mut tail, mut tortoise, mut steps) = (cdr, cdr, 0u64);
                    while let Some((item, _)) = self.pair(tail) {
                        if let Some(error) = self.ts_validate(item, language, level + 1)? { return Ok(Some(error)); }
                        tail = self.ts_tail_step(tail, &mut tortoise, &mut steps)?;
                    }
                    return Ok(None);
                }
                _ if self.is_string(car) && crate::prim::prims::vars::function_p(self, cdr)? => return Ok(None),
                _ => {}
            }
        }
        Ok(invalid(self, "Invalid predicate, see `treesit-thing-settings' for valid forms of predicate", Some(pred)))
    }
    /// A node type against the regexp PATTERN (`fast_c_string_match`).
    fn ts_type_match(&mut self, pattern: Value, node: native::Node) -> R<bool> {
        let Some(kind) = node.kind() else { return Ok(false) };
        if let Ok(view) = self.string_view(pattern)
            && let Some(matched) = native::literal_type_match(view.bytes(), kind)
        {
            return Ok(matched);
        }
        self.vm.bytes_search(pattern, kind, !kind.is_ascii(), None)
    }
    /// `treesit_traverse_match_predicate` on NODE, its function predicates
    /// answered by RESULTS in call order from USED on.
    fn ts_thing_match(&mut self, pred: Value, node: native::Node, parser: Value, named: bool, results: &[bool], used: &mut usize) -> R<Thing> {
        if named && !node.is_named() { return Ok(Thing::No); }
        let verdict = |b: bool| if b { Thing::Yes } else { Thing::No };
        if self.is_string(pred) { return Ok(verdict(self.ts_type_match(pred, node)?)); }
        let function = |used: &mut usize, f: Value, guarded: bool| match results.get(*used) {
            Some(&r) => { *used += 1; verdict(r) }
            None => Thing::Call { f, guarded },
        };
        if self.ts_function_pred(pred)? { return Ok(function(used, pred, true)); }
        if self.kind(pred) == Kind::Symbol {
            return Ok(match self.symbol_name(pred)?.as_str() {
                "named" => verdict(node.is_named()),
                "anonymous" => verdict(!node.is_named()),
                _ => {
                    let language = self.ts_parser(parser)?.language;
                    let definition = self.ts_thing_definition(pred, language)?;
                    return self.ts_thing_match(definition, node, parser, named, results, used);
                }
            });
        }
        let Some((car, cdr)) = self.pair(pred) else { return Ok(Thing::No) };
        let head = if self.kind(car) == Kind::Symbol { self.symbol_name(car)? } else { String::new() };
        match head.as_str() {
            "not" => {
                let inner = self.pair(cdr).map_or(Value::NIL, |(i, _)| i);
                Ok(match self.ts_thing_match(inner, node, parser, named, results, used)? {
                    Thing::Yes => Thing::No,
                    Thing::No => Thing::Yes,
                    call @ Thing::Call { .. } => call,
                })
            }
            "or" | "and" => {
                let (or, mut tail, mut tortoise, mut steps) = (head == "or", cdr, cdr, 0u64);
                while let Some((item, _)) = self.pair(tail) {
                    match self.ts_thing_match(item, node, parser, named, results, used)? {
                        Thing::Yes if or => return Ok(Thing::Yes),
                        Thing::No if !or => return Ok(Thing::No),
                        Thing::Call { f, guarded } => return Ok(Thing::Call { f, guarded }),
                        _ => tail = self.ts_tail_step(tail, &mut tortoise, &mut steps)?,
                    }
                }
                Ok(verdict(!or))
            }
            _ if self.is_string(car) && crate::prim::prims::vars::function_p(self, cdr)? => {
                if !self.ts_type_match(car, node)? { return Ok(Thing::No); }
                Ok(function(used, cdr, false))
            }
            _ => Ok(Thing::No),
        }
    }
    /// Validate PREDICATE for NODE's language at recursion LEVEL: Ok(false)
    /// when a missing thing makes the primitive return nil (`MISSING_OK`).
    fn ts_walk_validate_at(&mut self, node: Value, predicate: Value, missing_ok: bool, level: usize) -> R<bool> {
        let parser = self.ts_node(node)?.parser;
        let language = self.ts_parser(parser)?.language;
        match self.ts_validate(predicate, language, level)? {
            None => Ok(true),
            Some(("treesit-predicate-not-found", _)) if missing_ok => Ok(false),
            // GNU never defines this error symbol, so its xsignal1 is
            // signal's "Invalid error symbol".
            Some(("treesit-predicate-not-found", _)) => {
                let condition = self.intern("treesit-predicate-not-found");
                Err(self.ts_message("error", "Invalid error symbol", &[condition]))
            }
            // xsignal1 (ERR, DATA): DATA is the condition's one datum.
            Some((condition, data)) => Err(self.ts_signal(condition, &[data])),
        }
    }
    fn ts_walk_validate(&mut self, node: Value, predicate: Value, missing_ok: bool) -> R<bool> {
        self.ts_walk_validate_at(node, predicate, missing_ok, 0)
    }
    /// A walk task over CURSOR of NODE's parser.
    fn ts_walk_task(&mut self, node: Value, predicate: Value, process: Value, cursor: native::Cursor, tree: std::sync::Arc<native::Generation>, kind: ts::WalkKind) -> Value {
        let n = self.ts_node(node).ok().expect("a node");
        let (parser, timestamp) = (n.parser, n.timestamp);
        let values = vec![parser, predicate, process, Value::NIL];
        let walk = ts::Walk { cursor, tree, timestamp, results: Vec::new(), pending: None, kind };
        self.ts_allocate(ts::Object::Task(ts::Task { values, state: Box::new(RefCell::new(ts::TaskState::Walk(walk))) }))
    }

    pub(crate) fn ts_node_match_p(&mut self, node: Value, predicate: Value, ignore_missing: Value) -> R<Next> {
        if node == Value::NIL { return Ok(Next::Done(Value::NIL)); }
        let (ts_node, parser) = { let n = self.ts_node(node)?; (n.node, n.parser) };
        if self.is_string(predicate) {
            return Ok(Next::Done(Value::from_bool(self.ts_type_match(predicate, ts_node)?)));
        }
        let missing_ok = ignore_missing != Value::NIL;
        let effective = if self.kind(predicate) == Kind::Symbol && !self.ts_function_pred(predicate)? {
            match self.symbol_name(predicate)?.as_str() {
                "named" => return Ok(Next::Done(Value::from_bool(ts_node.is_named()))),
                "anonymous" => return Ok(Next::Done(Value::from_bool(!ts_node.is_named()))),
                _ => {
                    let language = self.ts_parser(parser)?.language;
                    let def = self.ts_thing_definition(predicate, language)?;
                    if def == Value::NIL {
                        if missing_ok { return Ok(Next::Done(Value::NIL)); }
                        let cond = self.intern("treesit-predicate-not-found");
                        return Err(self.ts_message("error", "Invalid error symbol", &[cond]));
                    }
                    if self.is_string(def) {
                        return Ok(Next::Done(Value::from_bool(self.ts_type_match(def, ts_node)?)));
                    }
                    if !self.ts_walk_validate_at(node, def, missing_ok, 1)? { return Ok(Next::Done(Value::NIL)); }
                    def
                }
            }
        } else {
            if !self.ts_walk_validate(node, predicate, missing_ok)? { return Ok(Next::Done(Value::NIL)); }
            predicate
        };
        let mut used = 0;
        match self.ts_thing_match(effective, ts_node, parser, false, &[], &mut used)? {
            Thing::Yes => Ok(Next::Done(Value::TRUE)),
            Thing::No => Ok(Next::Done(Value::NIL)),
            Thing::Call { f, guarded } => {
                let n = self.ts_node(node)?.clone();
                let task = self.ts_walk_task(node, effective, Value::NIL, native::Cursor::new(n.node), n.tree.clone(), ts::WalkKind::Match);
                Ok(self.ts_walk_call(task, f, node, guarded))
            }
        }
    }
    /// The parser's current tree and a cursor on NODE in it.
    fn ts_helper_cursor(&mut self, node: Value) -> R<Option<(native::Cursor, std::sync::Arc<native::Generation>)>> {
        let n = self.ts_node(node)?.clone();
        let Some(tree) = self.ts_parser(n.parser)?.core.borrow_mut().tree.as_mut().map(native::Tree::generation) else { return Ok(None) };
        Ok(native::cursor_on(&tree, n.node, RECURSION_LIMIT).map(|c| (c, tree)))
    }
    pub(crate) fn ts_search_subtree(&mut self, node: Value, predicate: Value, backward: Value, all: Value, depth: Value) -> R<Next> {
        self.ts_node(node)?;
        self.check_symbol(all)?;
        self.check_symbol(backward)?;
        let limit = self.ts_depth(depth)?;
        if !self.ts_walk_validate(node, predicate, true)? {
            return Ok(Next::Done(Value::NIL));
        }
        let Some((cursor, tree)) = self.ts_helper_cursor(node)? else { return Ok(Next::Done(Value::NIL)) };
        let kind = ts::WalkKind::Subtree { forward: backward == Value::NIL, named: all == Value::NIL, stack: vec![ts::Dfs::Enter { limit }] };
        let task = self.ts_walk_task(node, predicate, Value::NIL, cursor, tree, kind);
        self.ts_walk_run(task)
    }
    pub(crate) fn ts_search_forward(&mut self, start: Value, predicate: Value, backward: Value, all: Value) -> R<Next> {
        self.ts_node(start)?;
        self.check_symbol(all)?;
        self.check_symbol(backward)?;
        if !self.ts_walk_validate(start, predicate, true)? {
            return Ok(Next::Done(Value::NIL));
        }
        let Some((cursor, tree)) = self.ts_helper_cursor(start)? else { return Ok(Next::Done(Value::NIL)) };
        let kind = ts::WalkKind::Forward { forward: backward == Value::NIL, named: all == Value::NIL, phase: ts::ForwardPhase::Initial };
        let task = self.ts_walk_task(start, predicate, Value::NIL, cursor, tree, kind);
        self.ts_walk_run(task)
    }
    pub(crate) fn ts_induce_sparse_tree(&mut self, root: Value, predicate: Value, process: Value, depth: Value) -> R<Next> {
        self.ts_node(root)?;
        if process != Value::NIL && !crate::prim::prims::vars::function_p(self, process)? {
            return Err(Fault::Wrong("functionp", process));
        }
        let limit = self.ts_depth(depth)?;
        if !self.ts_walk_validate(root, predicate, true)? {
            return Ok(Next::Done(Value::NIL));
        }
        let n = self.ts_node(root)?.clone();
        let kind = ts::WalkKind::Sparse { stack: vec![ts::SparseFrame { limit, matched: false, children: false }], processing: false };
        let task = self.ts_walk_task(root, predicate, process, native::Cursor::new(n.node), n.tree.clone(), kind);
        let top = self.cons(Value::NIL, Value::NIL);
        self.ts_task_mut(task).values.push(top);
        self.ts_task_mut(task).values.push(top);
        self.ts_walk_run(task)
    }
    pub(super) fn ts_depth(&self, depth: Value) -> R<i64> {
        if depth == Value::NIL { return Ok(RECURSION_LIMIT); }
        if self.kind(depth) != Kind::Integer { return Err(Fault::Wrong("fixnump", depth)); }
        Ok(depth.integer_value().unwrap_or(0))
    }

    /// Resume TASK with VALUE, its pending call's result.
    pub(crate) fn ts_walk_resume(&mut self, task: Value, value: Value, guarded: bool, timestamp: u64) -> R<Next> {
        let parser = self.ts_task(task).values[WALK_PARSER];
        if guarded && self.ts_parser(parser)?.timestamp != timestamp {
            let f = self.ts_task(task).values[WALK_PENDING];
            return Err(self.ts_signal("treesit-buffer_changed", &[f]));
        }
        let processing = matches!(self.ts_walk(task).kind, ts::WalkKind::Sparse { processing: true, .. });
        if processing {
            self.ts_sparse_link(task, value);
        } else {
            self.ts_walk(task).results.push(value != Value::NIL);
        }
        self.ts_walk_run(task)
    }

    /// Match the cursor's node: Ok(Some(verdict)), or the call to make.
    fn ts_walk_match(&mut self, task: Value, named: bool) -> R<std::result::Result<bool, Next>> {
        let (node, results) = {
            let w = self.ts_walk(task);
            (w.cursor.node(), w.results.clone())
        };
        let (parser, predicate) = (self.ts_task(task).values[WALK_PARSER], self.ts_task(task).values[WALK_PREDICATE]);
        let mut used = 0;
        match self.ts_thing_match(predicate, node, parser, named, &results, &mut used)? {
            Thing::Yes => { self.ts_walk(task).results.clear(); Ok(Ok(true)) }
            Thing::No => { self.ts_walk(task).results.clear(); Ok(Ok(false)) }
            Thing::Call { f, guarded } => {
                let lisp_node = self.ts_walk_node(task, node);
                Ok(Err(self.ts_walk_call(task, f, lisp_node, guarded)))
            }
        }
    }
    fn ts_walk_node(&mut self, task: Value, node: native::Node) -> Value {
        let parser = self.ts_task(task).values[WALK_PARSER];
        let (tree, timestamp) = { let walk = self.ts_walk(task); (walk.tree.clone(), walk.timestamp) };
        self.ts_allocate(ts::Object::Node(ts::LispNode { parser, node, tree, timestamp }))
    }
    fn ts_walk_call(&mut self, task: Value, f: Value, node: Value, guarded: bool) -> Next {
        self.ts_task_mut(task).values[WALK_PENDING] = f;
        let parser = self.ts_task(task).values[WALK_PARSER];
        let timestamp = self.ts_parser(parser).map_or(0, |p| p.timestamp);
        self.ts_walk_pending(task, guarded, timestamp);
        Next::Call { f, args: vec![node], task }
    }
    fn ts_walk_pending(&mut self, task: Value, guarded: bool, timestamp: u64) {
        let mut w = self.ts_walk(task);
        w.pending = Some((guarded, timestamp));
    }
    pub(crate) fn ts_walk_pending_of(&self, task: Value) -> (bool, u64) {
        self.ts_walk(task).pending.take().unwrap_or((false, 0))
    }
    fn ts_walk_found(&mut self, task: Value) -> Next {
        let node = self.ts_walk(task).cursor.node();
        Next::Done(self.ts_walk_node(task, node))
    }

    /// Run TASK's walk until it finishes or calls Lisp.
    fn ts_walk_run(&mut self, task: Value) -> R<Next> {
        enum Kind { Match, Subtree(bool, bool), Forward(bool, bool), Sparse }
        let kind = match &self.ts_walk(task).kind {
            ts::WalkKind::Match => Kind::Match,
            ts::WalkKind::Subtree { forward, named, .. } => Kind::Subtree(*forward, *named),
            ts::WalkKind::Forward { forward, named, .. } => Kind::Forward(*forward, *named),
            ts::WalkKind::Sparse { .. } => Kind::Sparse,
        };
        match kind {
            Kind::Match => Ok(match self.ts_walk_match(task, false)? {
                Ok(found) => Next::Done(Value::from_bool(found)),
                Err(call) => call,
            }),
            Kind::Subtree(forward, named) => self.ts_subtree_run(task, forward, named),
            Kind::Forward(forward, named) => self.ts_forward_run(task, forward, named),
            Kind::Sparse => self.ts_sparse_run(task),
        }
    }
    fn ts_dfs_stack(&self, task: Value) -> std::cell::RefMut<'_, Vec<ts::Dfs>> {
        std::cell::RefMut::map(self.ts_walk(task), |w| match &mut w.kind {
            ts::WalkKind::Subtree { stack, .. } => stack,
            _ => unreachable!("a subtree walk"),
        })
    }
    /// `treesit_search_dfs`, iterative: each level is entered (its node
    /// matched, then its first child) or iterating its children.
    fn ts_subtree_run(&mut self, task: Value, forward: bool, named: bool) -> R<Next> {
        loop {
            let Some(&top) = self.ts_dfs_stack(task).last() else { return Ok(Next::Done(Value::NIL)) };
            match top {
                ts::Dfs::Enter { limit } => {
                    match self.ts_walk_match(task, named)? {
                        Ok(true) => return Ok(self.ts_walk_found(task)),
                        Ok(false) => {}
                        Err(call) => return Ok(call),
                    }
                    let entered = limit != 0 && native::step_child(&mut self.ts_walk(task).cursor, forward, named);
                    let mut stack = self.ts_dfs_stack(task);
                    stack.pop();
                    if entered {
                        stack.push(ts::Dfs::Children { limit });
                        stack.push(ts::Dfs::Enter { limit: limit - 1 });
                    }
                }
                ts::Dfs::Children { limit } => {
                    let more = native::step_sibling(&mut self.ts_walk(task).cursor, forward, false);
                    if more {
                        self.ts_dfs_stack(task).push(ts::Dfs::Enter { limit: limit - 1 });
                    } else {
                        self.ts_walk(task).cursor.parent();
                        self.ts_dfs_stack(task).pop();
                    }
                }
            }
        }
    }
    fn ts_forward_phase(&self, task: Value, phase: Option<ts::ForwardPhase>) -> ts::ForwardPhase {
        let mut w = self.ts_walk(task);
        let ts::WalkKind::Forward { phase: current, .. } = &mut w.kind else { unreachable!("a forward walk") };
        if let Some(phase) = phase { *current = phase; }
        *current
    }
    /// `treesit_search_forward`: leaves first, then upwards.
    fn ts_forward_run(&mut self, task: Value, forward: bool, named: bool) -> R<Next> {
        loop {
            match self.ts_forward_phase(task, None) {
                ts::ForwardPhase::Initial => {}
                ts::ForwardPhase::Leaf | ts::ForwardPhase::Parent => match self.ts_walk_match(task, named)? {
                    Ok(true) => return Ok(self.ts_walk_found(task)),
                    Ok(false) => {}
                    Err(call) => return Ok(call),
                },
            }
            let mut w = self.ts_walk(task);
            if native::step_sibling(&mut w.cursor, forward, named) {
                while native::step_child(&mut w.cursor, forward, false) {}
                drop(w);
                self.ts_forward_phase(task, Some(ts::ForwardPhase::Leaf));
            } else if w.cursor.parent() {
                drop(w);
                self.ts_forward_phase(task, Some(ts::ForwardPhase::Parent));
            } else {
                return Ok(Next::Done(Value::NIL));
            }
        }
    }
    fn ts_sparse_stack(&self, task: Value) -> std::cell::RefMut<'_, Vec<ts::SparseFrame>> {
        std::cell::RefMut::map(self.ts_walk(task), |w| match &mut w.kind {
            ts::WalkKind::Sparse { stack, .. } => stack,
            _ => unreachable!("a sparse walk"),
        })
    }
    fn ts_set_processing(&self, task: Value, on: bool) {
        if let ts::WalkKind::Sparse { processing, .. } = &mut self.ts_walk(task).kind { *processing = on; }
    }
    /// Add the matched VALUE as a child of the current level's parent, and
    /// make it the parent of the levels below (`treesit_build_sparse_tree`).
    fn ts_sparse_link(&mut self, task: Value, value: Value) {
        self.ts_set_processing(task, false);
        let depth = self.ts_sparse_stack(task).len();
        let parent = self.ts_task(task).values[WALK_PARENTS + depth];
        let this = self.cons(value, Value::NIL);
        let siblings = self.pair(parent).map_or(Value::NIL, |(_, d)| d);
        let linked = self.cons(this, siblings);
        let _ = self.setcdr(parent, linked);
        self.ts_task_mut(task).values[WALK_PARENTS + depth] = this;
        if let Some(top) = self.ts_sparse_stack(task).last_mut() { top.matched = true; }
        self.ts_sparse_descend(task);
    }
    /// Past a level's own match: into its first child, or done.
    fn ts_sparse_descend(&mut self, task: Value) {
        let top = *self.ts_sparse_stack(task).last().expect("a level");
        let entered = top.limit > 0 && self.ts_walk(task).cursor.first_child();
        if let Some(t) = self.ts_sparse_stack(task).last_mut() { t.children = true; }
        if entered {
            self.ts_sparse_push(task, top.limit - 1);
        } else {
            self.ts_sparse_finish(task, false);
        }
    }
    fn ts_sparse_push(&mut self, task: Value, limit: i64) {
        let depth = self.ts_sparse_stack(task).len();
        let parent = self.ts_task(task).values[WALK_PARENTS + depth];
        let values = &mut self.ts_task_mut(task).values;
        values.truncate(WALK_PARENTS + depth + 1);
        values.push(parent);
        self.ts_sparse_stack(task).push(ts::SparseFrame { limit, matched: false, children: false });
    }
    /// End the current level, its children reversed when it matched.
    fn ts_sparse_finish(&mut self, task: Value, back_up: bool) {
        if back_up { self.ts_walk(task).cursor.parent(); }
        let depth = self.ts_sparse_stack(task).len();
        let frame = self.ts_sparse_stack(task).pop().expect("a level");
        if frame.matched {
            let this = self.ts_task(task).values[WALK_PARENTS + depth];
            self.ts_nreverse_cdr(this);
        }
    }
    fn ts_nreverse_cdr(&mut self, cell: Value) {
        let children = self.ts_list_values(self.pair(cell).map_or(Value::NIL, |(_, d)| d));
        let reversed: Vec<Value> = children.into_iter().rev().collect();
        let list = self.list(&reversed);
        let _ = self.setcdr(cell, list);
    }
    /// `treesit_build_sparse_tree`, iterative.
    fn ts_sparse_run(&mut self, task: Value) -> R<Next> {
        loop {
            let Some(&top) = self.ts_sparse_stack(task).last() else {
                let root = self.ts_task(task).values[WALK_PARENTS];
                self.ts_nreverse_cdr(root);
                let empty = self.pair(root).is_none_or(|(_, d)| d == Value::NIL);
                return Ok(Next::Done(if empty { Value::NIL } else { root }));
            };
            if top.children {
                let more = self.ts_walk(task).cursor.next_sibling();
                if more {
                    self.ts_sparse_push(task, top.limit - 1);
                } else {
                    self.ts_sparse_finish(task, true);
                }
                continue;
            }
            match self.ts_walk_match(task, false)? {
                Ok(true) => {
                    let node = self.ts_walk(task).cursor.node();
                    let lisp_node = self.ts_walk_node(task, node);
                    let process = self.ts_task(task).values[WALK_PROCESS];
                    if process != Value::NIL {
                        self.ts_set_processing(task, true);
                        return Ok(self.ts_walk_call(task, process, lisp_node, true));
                    }
                    self.ts_sparse_link(task, lisp_node);
                }
                Ok(false) => self.ts_sparse_descend(task),
                Err(call) => return Ok(call),
            }
        }
    }
}

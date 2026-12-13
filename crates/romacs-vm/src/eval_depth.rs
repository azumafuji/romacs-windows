//! GNU eval.c evaluation-depth storage and emergency reserve contract.
use super::*;

const MAX_DEPTH: &str = "max-lisp-eval-depth";
const RESERVE: &str = "lisp-eval-depth-reserve";

// A byte reserve for the largest compiler/condition paths, NOT a native depth
// limit. Unknown stack bounds fail closed rather than guessing a depth. It
// must stay well under the smallest thread a VM legitimately runs on:
// 256 KiB refused every compile on traversal.rs's 256 KiB dispatch thread.
// Reentry does not depend on it: execute_args/load/lazy compile grow a fresh
// segment below a 256-512 KiB red zone before running.
pub(super) const NATIVE_STACK_HEADROOM: usize = 128 * 1024;
#[inline(never)]
pub(super) fn native_stack_room() -> bool {
    stacker::remaining_stack().is_some_and(|bytes| bytes >= NATIVE_STACK_HEADROOM)
}

/// What a compile signals when its native stack runs out.
pub(super) const COMPILE_EXHAUSTED: &str = "native stack exhausted while compiling Lisp";
/// The room a compile keeps before each step over a form, and the segment it
/// grows by when less is left: the reader's, which are the evaluator's nested
/// callbacks' (`threaded_lend`).
const COMPILE_RED_ZONE: usize = 512 * 1024;
const COMPILE_SEGMENT: usize = 2 * 1024 * 1024;
/// The native stack a compile counts on below where it began, on any thread:
/// more than Linux's 8 MiB main thread left a top-level form (7.9 MiB), so
/// what compiled there still does, the steps' own checks counted. A compile
/// that begins with less grows segments up to this (Linux's main thread one,
/// Windows's 1 MiB one six); past it, the room left decides, as before.
const COMPILE_STACK: usize = 9 * 1024 * 1024;

thread_local! {
    /// The segments the compile open on this thread may still grow; None
    /// while none is open. Kept per thread, as the stack it counts is.
    static COMPILE_SEGMENTS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Puts the allowance back as it was when it drops, unwinding too.
struct Allowance(Option<usize>);
impl Drop for Allowance {
    fn drop(&mut self) {
        COMPILE_SEGMENTS.set(self.0);
    }
}

/// Whether a step of the open compile can run in place: one is open on this
/// thread and more than the red zone is left. Most steps can, and run with no
/// frame of `compile_step`'s, as they did before it.
#[inline(never)]
pub(super) fn compile_room() -> bool {
    COMPILE_SEGMENTS.get().is_some() && stacker::remaining_stack().is_some_and(|room| room >= COMPILE_RED_ZONE)
}

/// RUN, one step of a compile's recursion over a form (`expr`, `expr_value`),
/// with native stack for it, where `compile_room` says no. A step
/// that finds less than the red zone left grows a segment while the compile's
/// allowance lasts; once it is spent, steps run on the room left and refuse
/// below the headroom, as each step did before. The outermost step sets the
/// allowance: the segments that bring its room up to `COMPILE_STACK`, or none
/// when it begins below the headroom, which refuses at once as before. A
/// compile begun inside it (a macro's expander evaluating) shares it, so a
/// thread's compiles hold that many segments at most: a cyclic or runaway
/// form ends at the refusal, in bounded memory. Growing enters no Lisp and
/// collects nothing.
#[cold]
#[inline(never)]
pub(super) fn compile_step<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    let Some(room) = stacker::remaining_stack() else { return Err(COMPILE_EXHAUSTED.into()) };
    let open = COMPILE_SEGMENTS.get();
    // Made only for the outermost step: a guard made and dropped would put None back.
    let _close = if open.is_none() { Some(Allowance(None)) } else { None };
    let segments = || if room < NATIVE_STACK_HEADROOM { 0 } else { COMPILE_STACK.saturating_sub(room).div_ceil(COMPILE_SEGMENT - COMPILE_RED_ZONE) };
    let left = open.unwrap_or_else(segments);
    if room >= COMPILE_RED_ZONE || left == 0 {
        if room < NATIVE_STACK_HEADROOM {
            return Err(COMPILE_EXHAUSTED.into());
        }
        COMPILE_SEGMENTS.set(Some(left));
        return run();
    }
    COMPILE_SEGMENTS.set(Some(left - 1));
    let _back = Allowance(Some(left));
    stacker::grow(COMPILE_SEGMENT, run)
}

/// The room a walk over a form's tree (a clone, a literal) keeps before each
/// level: a level's frame is a few KiB at most, and a smaller zone than a
/// compile step's grows less often at a form that is wide where room is short.
const TREE_RED_ZONE: usize = 128 * 1024;

/// RUN, one level of a walk over a form's tree (a form's clone, `literal`),
/// with `TREE_RED_ZONE` free: grown when less is left, by the compile's
/// segment. A tree is finite and is no Lisp, so the walk ends by itself, in
/// stack its own depth bounds: it takes no allowance and never refuses. Its
/// callers walk leaves in place.
pub(crate) fn grown<T>(run: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(TREE_RED_ZONE, COMPILE_SEGMENT, run)
}

/// The current native stack pointer, read without a call so the threaded
/// handlers keep their sibling calls.
#[inline(always)]
pub(super) fn stack_pointer() -> usize {
    let sp: usize;
    // SAFETY: the instruction copies the stack pointer into a register and
    // touches no memory, stack or flags, as its options declare.
    // UNSAFE(inline asm: no crate reads the stack pointer without a call)
    #[cfg(target_arch = "x86_64")]
    unsafe { std::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags)) };
    // SAFETY: as above, on aarch64.
    // UNSAFE(inline asm: no crate reads the stack pointer without a call)
    #[cfg(target_arch = "aarch64")]
    unsafe { std::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags)) };
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    { sp = stacker::remaining_stack().map_or(0, |r| r.saturating_add(NATIVE_STACK_HEADROOM)) };
    sp
}

/// The address below which fewer than NATIVE_STACK_HEADROOM bytes remain on
/// the current stack segment; usize::MAX (refuse) when the bound is unknown.
/// Valid for the segment it is computed on: each engine computes its own.
pub(super) fn native_stack_floor() -> usize {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    { stacker::remaining_stack().map_or(usize::MAX, |rem| stack_pointer().saturating_sub(rem).saturating_add(NATIVE_STACK_HEADROOM)) }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    { NATIVE_STACK_HEADROOM.saturating_mul(2) }
}
/// `native_stack_floor` from ROOM, what `stacker::remaining_stack` read just
/// now on this segment.
pub(super) fn native_stack_floor_from(room: usize) -> usize {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    { stack_pointer().saturating_sub(room).saturating_add(NATIVE_STACK_HEADROOM) }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    { let _ = room; NATIVE_STACK_HEADROOM.saturating_mul(2) }
}

impl Vm {
    /// `literal` of an element of a form it converts, as a quoted constant or
    /// a lambda's held body is converted whole: a list or vector a level of
    /// the walk (`grown`), a leaf in place.
    pub(super) fn literal_step(&mut self, f: &Form) -> Result<Value> {
        if f.is_leaf() { self.literal(f) } else { grown(|| self.literal(f)) }
    }
    /// `expr` of F, a form the compiler made for this step (an expansion, a
    /// rewrite, a datum's tree, a call it built), then F dropped by a loop
    /// (`Form::discard`): a form the compiler made can nest deeper than any
    /// stack (a `cond` of many clauses becomes as deep a chain of `if`), and
    /// a refusal returns through every step with little room left.
    pub(crate) fn expr_owned(&mut self, b: &mut Builder, f: Form) -> Result<usize> {
        let compiled = self.expr(b, &f);
        f.discard();
        compiled
    }
    /// `expr_inner` of F as a step `compile_room` refused to run in place,
    /// its closure out of `expr`'s frame, which every level of a compile holds.
    #[inline(never)]
    pub(crate) fn expr_stepped(&mut self, b: &mut Builder, f: &Form) -> Result<usize> {
        compile_step(|| self.expr_inner(b, f))
    }
    /// `expr_datum` of VALUE as such a step, as `expr_stepped` for `expr_value`.
    #[inline(never)]
    pub(crate) fn expr_datum_stepped(&mut self, b: &mut Builder, value: Value) -> Result<usize> {
        compile_step(|| self.expr_datum(b, value))
    }
    /// The current buffer's object index and its local value of
    /// `max-lisp-eval-depth`, if it has one: GNU swaps that binding into the
    /// C variable at set-buffer, so evaluation reads it.
    fn eval_limit_local(&self) -> Option<crate::variable_runtime::LocalEntry> {
        let symbol = self.forwarded.eval_limit_symbol;
        if symbol == usize::MAX {
            return None;
        }
        let buffer = self.buffer_cell().object_index_if()?;
        Some(crate::variable_runtime::LocalEntry { buffer, at: self.local_at(buffer, symbol)?.ok()? })
    }
    /// `max-lisp-eval-depth' as evaluation reads it: the current buffer's
    /// binding (its local one, else the C storage).
    pub(super) fn eval_limit(&mut self) -> i64 {
        match self.eval_limit_local() {
            Some(local) => self.local_value(local).integer_value().unwrap_or(0),
            None => self.forwarded.eval_limit(),
        }
    }
    fn set_eval_limit(&mut self, limit: i64) {
        match self.eval_limit_local() {
            Some(local) => self.store_local(local.buffer, self.forwarded.eval_limit_symbol, Ok(local.at), crate::variable_runtime::LocalStore::Set(Value::integer(limit).expect("eval depth limit is a fixnum"))),
            None => self.forwarded.set_integer(MAX_DEPTH, limit),
        }
    }
    /// GNU eval.c:2604-2609: limits below 100 are raised, not merely read as 100.
    pub(super) fn eval_depth_limit(&mut self) -> usize {
        let old = self.eval_limit();
        let limit = if (self.mutator.eval_depth as u128) > old.max(0) as u128 && old < 100 { 100 } else { old };
        if limit != old { self.set_eval_limit(limit); }
        usize::try_from(limit).unwrap_or(0)
    }

    /// Check an already incremented depth; entry/exit ownership stays with the engine.
    #[inline]
    pub(super) fn check_eval_depth(&mut self) -> Result<()> {
        // The common case inline, as `threaded::depth_room`: a global limit
        // of 100 or more, not exceeded, which `eval_depth_limit` would leave
        // as it is. Every call from Rust checks it.
        if self.forwarded.eval_limit_symbol == usize::MAX {
            let limit = self.forwarded.eval_limit();
            if limit >= 100 && usize::try_from(limit).is_ok_and(|limit| self.mutator.eval_depth <= limit) {
                return Ok(());
            }
        }
        self.check_eval_depth_cold()
    }

    /// `check_eval_depth` past its inline case: a buffer-local limit, or a
    /// limit under 100 or exceeded.
    #[cold]
    #[inline(never)]
    fn check_eval_depth_cold(&mut self) -> Result<()> {
        let limit = if self.forwarded.eval_limit_symbol == usize::MAX { self.forwarded.eval_limit() } else { self.eval_limit() };
        if limit >= 100 && usize::try_from(limit).is_ok_and(|limit| self.mutator.eval_depth <= limit) {
            return Ok(());
        }
        if self.mutator.eval_depth > self.eval_depth_limit() {
            Err("excessive-lisp-nesting".into())
        } else {
            Ok(())
        }
    }

    /// GNU eval.c:266-276. The returned integer is the unwind token: callers
    /// must restore it on every exit, in LIFO order. No Lisp call site exists
    /// yet for debugger/handler-bind; signal-hook-function borrows twenty.
    pub(super) fn max_ensure_room(&mut self, room: i64) -> Option<i64> {
        let depth = i64::try_from(self.mutator.eval_depth).unwrap_or(i64::MAX);
        let sum = depth.checked_add(room).unwrap_or(i64::MAX);
        let old = self.eval_limit();
        let reserve = self.forwarded.integer(RESERVE);
        // Widen the difference: a negative user limit must not wrap before
        // the minimum with the (bounded) reserve has been taken.
        let diff = (i128::from(sum) - i128::from(old)).min(i128::from(reserve));
        if diff <= 0 {
            return None;
        }
        let diff = i64::try_from(diff).expect("positive difference bounded by reserve");
        self.set_eval_limit(old + diff);
        self.forwarded.set_integer(RESERVE, reserve - diff);
        Some(old)
    }

    /// GNU eval.c:255-260: return CURRENT max minus saved max to CURRENT
    /// reserve; do not restore a saved pair (Lisp may have changed either).
    pub(super) fn restore_stack_limits(&mut self, old_depth: i64) {
        let current = self.eval_limit();
        let reserve = self.forwarded.integer(RESERVE);
        let restored = i128::from(reserve) + i128::from(current) - i128::from(old_depth);
        let restored = i64::try_from(restored).expect("restored eval reserve fits intmax_t");
        self.forwarded.set_integer(RESERVE, restored);
        self.set_eval_limit(old_depth);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A compile on a small thread (256 KiB; Windows's main thread has
    /// 1 MiB), called from Rust so that no engine grows the stack first: a
    /// form 250 levels deep compiles and runs on grown segments (`expr`); a
    /// constant quoted 20,000 deep, more than one segment holds in any build,
    /// converts (`literal`, which had no check at all), and a form that deep clones
    /// (`Form::clone`, as `and` rewrites clone an operand); a datum compiled
    /// as it is (`expr_value`) that contains itself, or nests 100,000 deep,
    /// ends at the refusal once the compile's segments are spent, as does an
    /// `or` chain 2,000 deep, whose rewrites' deep copies are dropped as the
    /// refusal returns with little room (`expr_owned`), and a `cond` of
    /// 100,000 clauses, which the rewrite makes an `if` chain that deep, more
    /// than a recursive drop could. After each refusal the allowance is back:
    /// the deep form compiles again, and so does a small one. A compile
    /// entered with less than the headroom left still refuses at once
    /// (`tests/eval_depth.rs` holds that too). The test's own deep forms
    /// drop by a loop (`Form::discard`).
    #[test]
    fn compile_grows_within_its_bound_on_a_small_thread() {
        let seen = std::thread::Builder::new().stack_size(256 << 10).spawn(|| {
            let mut vm = Vm::new();
            let nested = |n: usize| (0..n).fold(Form::Int(0), |inner, _| Form::List(vec![Form::Sym("+".into()), Form::Int(1), inner]));
            let ran = |vm: &mut Vm, compiled: Result<usize>| match compiled.and_then(|f| vm.execute_raw(f)) {
                Ok(value) => {
                    let (mut value, mut depth) = (value, 0);
                    while let Some((car, _)) = vm.cons_pair_if(value) {
                        (value, depth) = (car, depth + 1);
                    }
                    if depth > 0 { depth.to_string() } else { vm.display(value).unwrap() }
                }
                Err(e) => format!("VM-ERROR {e}"),
            };
            let compiled = vm.compile(&nested(250));
            let mut seen = vec![ran(&mut vm, compiled)];
            let quoted = Form::List(vec![Form::Sym("quote".into()), (0..20_000).fold(Form::Int(0), |inner, _| Form::List(vec![inner]))]);
            let compiled = vm.compile(&quoted);
            seen.push(ran(&mut vm, compiled));
            let copy = quoted.clone();
            let (mut form, mut depth) = (&copy, 0);
            while let Form::List(items) = form {
                (form, depth) = (items.last().unwrap(), depth + 1);
            }
            seen.push(depth.to_string());
            quoted.discard();
            copy.discard();
            let (cycle, _) = vm.read_source_raw("#1=(+ 1 #1#)").unwrap().unwrap();
            let compiled = vm.compile_request(crate::node::Node::V(cycle)).map(|(f, _)| f);
            seen.push(ran(&mut vm, compiled));
            let compiled = vm.compile(&nested(250));
            seen.push(ran(&mut vm, compiled));
            let (plus, one) = (vm.intern("+"), Value::integer(1).unwrap());
            let deep = (0..100_000).fold(Value::integer(0).unwrap(), |inner, _| {
                let tail = vm.alloc_cons(inner, Value::NIL);
                let tail = vm.alloc_cons(one, tail);
                vm.alloc_cons(plus, tail)
            });
            let compiled = vm.compile_request(crate::node::Node::V(deep)).map(|(f, _)| f);
            seen.push(ran(&mut vm, compiled));
            for n in [250, 5] {
                let compiled = vm.compile(&nested(n));
                seen.push(ran(&mut vm, compiled));
            }
            let or = (0..2000).fold(Form::Int(7), |inner, _| Form::List(vec![Form::Sym("or".into()), Form::Sym("nil".into()), inner]));
            let compiled = vm.compile(&or);
            seen.push(ran(&mut vm, compiled));
            or.discard();
            let clauses = (0..100_000).map(|_| Form::List(vec![Form::Sym("nil".into()), Form::Int(1)]));
            let cond = Form::List(std::iter::once(Form::Sym("cond".into())).chain(clauses).collect());
            let compiled = vm.compile(&cond);
            seen.push(ran(&mut vm, compiled));
            let compiled = compiled_low(&mut vm);
            seen.push(ran(&mut vm, compiled));
            let compiled = vm.compile(&nested(5));
            seen.push(ran(&mut vm, compiled));
            seen
        }).unwrap().join().unwrap();
        let refused = format!("VM-ERROR {COMPILE_EXHAUSTED}");
        assert_eq!(seen, ["250", "20000", "20001", &refused, "250", &refused, "250", "5", &refused, &refused, &refused, "5"]);
    }

    /// The segments a step grew come back when it returns: on a small thread
    /// (256 KiB), two forms side by side, each nested three quarters as deep
    /// as one compile holds (found by search, so whatever the build's frames),
    /// both compile; twice that depth does not. Were the first form's segments
    /// not given back, the second would have a quarter of them, and refuse.
    #[test]
    fn a_steps_segments_come_back_when_it_returns() {
        let (deep, both, twice) = std::thread::Builder::new().stack_size(256 << 10).spawn(|| {
            let mut vm = Vm::new();
            let (mut low, mut high) = (64, 128);
            while high < 1 << 20 && compiles(&mut vm, high) {
                (low, high) = (high, high * 2);
            }
            while high - low > low / 16 {
                let middle = (low + high) / 2;
                if compiles(&mut vm, middle) { low = middle } else { high = middle }
            }
            let deep = low * 3 / 4;
            let pair = Form::List(vec![Form::Sym("progn".into()), plus_chain(deep), plus_chain(deep)]);
            let both = vm.compile(&pair).and_then(|f| vm.execute_raw(f)).and_then(|value| vm.display(value));
            pair.discard();
            (deep, both, compiles(&mut vm, 2 * deep))
        }).unwrap().join().unwrap();
        assert_eq!((both, twice), (Ok(deep.to_string()), false));
    }

    /// (+ 1 (+ 1 ... 0)), N levels.
    fn plus_chain(n: usize) -> Form {
        (0..n).fold(Form::Int(0), |inner, _| Form::List(vec![Form::Sym("+".into()), Form::Int(1), inner]))
    }

    /// Whether `plus_chain` N compiles.
    fn compiles(vm: &mut Vm, n: usize) -> bool {
        let form = plus_chain(n);
        let compiled = vm.compile(&form).is_ok();
        form.discard();
        compiled
    }

    /// A step refused inside an open compile leaves the compile's allowance
    /// as it was: on a 12 MiB thread a compile has room enough to need no
    /// segment (an allowance of 0), and a step taken with less than the
    /// headroom left refuses; the steps after it share the same allowance,
    /// not a fresh one.
    #[test]
    fn a_refused_step_keeps_the_open_allowance() {
        let seen = std::thread::Builder::new().stack_size(12 << 20).spawn(|| {
            let inside = compile_step(|| {
                let open = COMPILE_SEGMENTS.get();
                let refused = low(&|| compile_step(|| Ok(())));
                Ok((open, refused, COMPILE_SEGMENTS.get()))
            });
            (inside, COMPILE_SEGMENTS.get())
        }).unwrap().join().unwrap();
        assert_eq!(seen, (Ok((Some(0), Err(COMPILE_EXHAUSTED.into()), Some(0))), None));
    }

    /// RUN below a recursion of 16 KiB frames, with less than the headroom left.
    #[inline(never)]
    fn low<T>(run: &dyn Fn() -> T) -> T {
        let mut ballast = [0u8; 16 * 1024];
        std::hint::black_box(&mut ballast);
        let done = if stacker::remaining_stack().is_some_and(|room| room <= 96 * 1024) { run() } else { low(run) };
        std::hint::black_box(&ballast);
        done
    }

    /// `compile` of 42 called with less than the headroom left, below a
    /// recursion of 16 KiB frames.
    #[inline(never)]
    fn compiled_low(vm: &mut Vm) -> Result<usize> {
        let mut ballast = [0u8; 16 * 1024];
        std::hint::black_box(&mut ballast);
        let low = stacker::remaining_stack().is_some_and(|room| room <= 96 * 1024);
        let compiled = if low { vm.compile(&Form::Int(42)) } else { compiled_low(vm) };
        std::hint::black_box(&ballast);
        compiled
    }

    fn number(vm: &mut Vm, name: &str) -> i64 {
        let slot = vm.slot(name);
        let fwd = vm.forwarding(slot).expect("forwarded depth integer");
        vm.forwarded_value(fwd).unwrap().integer_value().unwrap()
    }

    fn limits(vm: &mut Vm, max: i64, reserve: i64) {
        vm.forwarded.set_integer(MAX_DEPTH, max);
        vm.forwarded.set_integer(RESERVE, reserve);
    }

    #[test]
    fn forwarded_defaults_and_integer_contract() {
        let mut vm = Vm::new();
        for (name, expected) in [
            ("max-lisp-eval-depth", 1600),
            ("lisp-eval-depth-reserve", 200),
        ] {
            let slot = vm.slot(name);
            assert!(
                matches!(vm.forwarding(slot), Some(forwarded::Fwd::Int(_))),
                "DEPTH_FORWARDED: {name}"
            );
            assert_eq!(number(&mut vm, name), expected, "DEPTH_DEFAULT: {name}");
            let value = vm
                .eval_source_raw(&format!(
                    "(condition-case e (setq {name} 'bad) (wrong-type-argument (car e)))"
                ))
                .unwrap();
            assert_eq!(vm.display(value).unwrap(), "wrong-type-argument", "DEPTH_INTEGER_TYPE: {name}");
            let value = vm
                .eval_source_raw(&format!("(let (({name} 321)) {name})"))
                .unwrap();
            assert_eq!(value.integer_value(), Some(321), "DEPTH_LET_BINDS: {name}");
            assert_eq!(number(&mut vm, name), expected, "DEPTH_LET_RESTORES: {name}");
        }
        assert_eq!(vm.mutator.eval_depth, 0);
    }

    #[test]
    fn limit_clamps_and_checks_strict_boundary() {
        let mut vm = Vm::new();
        limits(&mut vm, -2, 200);
        vm.mutator.eval_depth = 99;
        assert_eq!(vm.eval_depth_limit(), 100, "DEPTH_CLAMP");
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 100);
        vm.mutator.eval_depth = 100;
        assert!(vm.check_eval_depth().is_ok(), "DEPTH_BOUNDARY_INCLUSIVE");
        vm.mutator.eval_depth = 101;
        assert!(vm.check_eval_depth().is_err(), "DEPTH_BOUNDARY");
    }

    /// The check's fast path (a limit of 100 or more, not exceeded) reads a
    /// buffer-local limit, and leaves a limit below 100 to GNU's raise, which
    /// happens only once the depth exceeds it.
    #[test]
    fn check_reads_a_buffer_local_limit_and_raises_only_past_a_low_one() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(set (make-local-variable 'max-lisp-eval-depth) 150)").unwrap();
        vm.mutator.eval_depth = 150;
        assert!(vm.check_eval_depth().is_ok(), "LOCAL_BOUNDARY_INCLUSIVE");
        vm.mutator.eval_depth = 151;
        assert!(vm.check_eval_depth().is_err(), "LOCAL_LIMIT");
        let mut vm = Vm::new();
        limits(&mut vm, 50, 200);
        vm.mutator.eval_depth = 50;
        assert!(vm.check_eval_depth().is_ok(), "LOW_LIMIT_NOT_EXCEEDED");
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 50, "LOW_LIMIT_KEPT");
        vm.mutator.eval_depth = 51;
        assert!(vm.check_eval_depth().is_ok(), "LOW_LIMIT_RAISED");
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 100, "LOW_LIMIT_RAISED_TO_100");
    }

    #[test]
    fn reserve_borrow_and_exact_restoration_arithmetic() {
        let mut vm = Vm::new();
        limits(&mut vm, 1600, 200);
        vm.mutator.eval_depth = 1590;
        let old = vm.max_ensure_room(50).expect("DEPTH_RESERVE_BORROW");
        assert_eq!(old, 1600, "DEPTH_RESERVE_TOKEN");
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 1640, "DEPTH_RESERVE_RAISED");
        assert_eq!(number(&mut vm, "lisp-eval-depth-reserve"), 160, "DEPTH_RESERVE_TAKEN");
        // GNU restores from CURRENT values, not a snapshot of both globals.
        limits(&mut vm, 1660, 123);
        vm.restore_stack_limits(old);
        assert_eq!(
            number(&mut vm, "max-lisp-eval-depth"),
            1600,
            "DEPTH_RESTORE"
        );
        assert_eq!(number(&mut vm, "lisp-eval-depth-reserve"), 183, "DEPTH_RESTORE_RESERVE_FROM_CURRENT");
    }

    #[test]
    fn reserve_caps_noops_and_nested_tokens() {
        let mut vm = Vm::new();
        limits(&mut vm, 1600, 200);
        vm.mutator.eval_depth = 1500;
        assert_eq!(vm.max_ensure_room(50), None, "DEPTH_RESERVE_NOOP");
        vm.mutator.eval_depth = 1590;
        let outer = vm.max_ensure_room(50).expect("DEPTH_RESERVE_NESTED");
        let inner = vm.max_ensure_room(1000).unwrap();
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 1800, "DEPTH_RESERVE_CAPPED");
        assert_eq!(number(&mut vm, "lisp-eval-depth-reserve"), 0, "DEPTH_RESERVE_EXHAUSTED");
        assert_eq!(vm.max_ensure_room(1000), None, "DEPTH_RESERVE_EMPTY_NOOP");
        vm.restore_stack_limits(inner);
        vm.restore_stack_limits(outer);
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 1600, "DEPTH_NESTED_RESTORE_MAX");
        assert_eq!(number(&mut vm, "lisp-eval-depth-reserve"), 200, "DEPTH_NESTED_RESTORE_RESERVE");
        limits(&mut vm, 1600, -5);
        assert_eq!(vm.max_ensure_room(1000), None, "DEPTH_NEGATIVE_RESERVE_NOOP");
    }

    #[test]
    fn reserve_checked_sum_overflow_saturates_before_borrow() {
        let mut vm = Vm::new();
        limits(&mut vm, 1600, 200);
        vm.mutator.eval_depth = usize::MAX;
        let old = vm
            .max_ensure_room(i64::MAX)
            .expect("DEPTH_RESERVE_OVERFLOW");
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 1800, "DEPTH_OVERFLOW_CAPPED");
        assert_eq!(number(&mut vm, "lisp-eval-depth-reserve"), 0, "DEPTH_OVERFLOW_TAKEN");
        vm.restore_stack_limits(old);
        assert_eq!(number(&mut vm, "max-lisp-eval-depth"), 1600);
        assert_eq!(number(&mut vm, "lisp-eval-depth-reserve"), 200);
    }
}

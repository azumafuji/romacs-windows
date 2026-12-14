//! Keep native values visible to the collector across calls into Lisp.
//! Normal returns release frames in order. Only an embedder outside the
//! engine can catch a panic and restore that boundary.
use crate::{Value, Vm};

/// Values a native frame keeps across a call that can run Lisp: a span of
/// `external_roots`, pushed before the call and read back by index after it,
/// so only the forwarded copy is used. Frames nest; release each in reverse
/// order on every exit, the failing ones included. A panic leaves them to
/// whatever catches it (`Vm::catching`).
#[must_use = "a root frame is released on every exit"]
pub(crate) struct RootFrame {
    base: usize,
    len: usize,
    /// Only compared, to refuse a frame of another VM.
    vm: *const Vm,
}
// A frame holds indices into traced external_roots. Every access checks
// the VM address for identity without dereferencing it.
// SAFETY: UNSAFE(the brand requires a manual Plain proof) Neither the indices nor the address contain a Lisp Value.
unsafe impl crate::brand::Plain for RootFrame {}

impl RootFrame {
    #[inline]
    fn span(&self, vm: &Vm) -> std::ops::Range<usize> {
        assert!(std::ptr::eq(self.vm, vm), "a root frame of another VM");
        self.base..self.base + self.len
    }

    #[inline]
    fn index(&self, vm: &Vm, i: usize) -> usize {
        let span = self.span(vm);
        assert!(i < self.len, "root frame index");
        span.start + i
    }

    /// Consume the handle so a caller cannot use this frame after release.
    #[inline]
    fn release(self, vm: &mut Vm) {
        let span = self.span(vm);
        let roots = &mut vm.mutator.external_roots;
        assert_eq!(roots.len(), span.end, "root frames are released in reverse order");
        roots.truncate(span.start);
    }
}

/// What can stand at a `Vm::catching` outside any engine, for a panic to put
/// back: an embedder's root frames and holds, the bindings, handlers and
/// backtrace entries below it, watchers already running, the Lisp depth,
/// and the caller's native quit permission.
struct NestingMark {
    roots: usize,
    holds: usize,
    dynamic: usize,
    retrap: usize,
    handlers: usize,
    backtrace: usize,
    eval_depth: usize,
    /// The entries the mutator runs (`Boundaries::entries`).
    entries: u32,
    native_quit: bool,
    macro_record: crate::macro_record::RecordMark,
}

impl Vm {
    /// Keep VALUES on the native root stack until the matching release.
    pub(crate) fn root_frame(&mut self, values: &[Value]) -> RootFrame {
        let base = self.mutator.external_roots.len();
        self.mutator.external_roots.extend_from_slice(values);
        RootFrame { base, len: values.len(), vm: std::ptr::from_ref(self) }
    }
    pub(crate) fn rooted(&self, frame: &RootFrame, i: usize) -> Value {
        let index = frame.index(self, i);
        self.mutator.external_roots[index]
    }
    pub(crate) fn set_rooted(&mut self, frame: &RootFrame, i: usize, value: Value) {
        let index = frame.index(self, i);
        self.mutator.external_roots[index] = value;
    }
    /// FRAME's values, forwarded.
    pub(crate) fn rooted_values(&self, frame: &RootFrame) -> &[Value] {
        &self.mutator.external_roots[frame.span(self)]
    }
    /// Release FRAME, returning its forwarded values.
    pub(crate) fn release_frame<const N: usize>(&mut self, frame: RootFrame) -> [Value; N] {
        let Ok(values) = self.rooted_values(&frame).try_into() else { panic!("root frames are released whole") };
        frame.release(self);
        values
    }

    /// The leaf callback for a frame whose values are no longer needed.
    pub(crate) fn drop_frame(&mut self, frame: RootFrame) {
        frame.release(self);
    }
    /// GNU's `garbage_collection_inhibited`, derived from its owners: a
    /// collection may run only when no frame keeps heap Values in untraced
    /// Rust storage. Those are OWN unsuspended engines (the caller's own),
    /// no other running engine outside `suspended`, no open compiler
    /// builder, no watcher notification from an unrooted native writer, and
    /// no native write waiting for its engine (`deferred_writes`, untraced).
    /// Every other native frame on the stack holds its Values in traced
    /// storage: a binding, a `#:` slot or a [`RootFrame`].
    /// The REENTRY annotations checked by `tests/reentry_sites.rs`
    /// explain how each call preserves its live values.
    pub(crate) fn may_collect(&self, own: usize) -> bool {
        self.mutator.gc_holds == 0 && self.mutator.deferred_writes.is_empty()
            && self.mutator.running_engines.saturating_sub(self.mutator_rest.suspended.len()) == own
    }
    /// RUN on ARGS in the reused kernel file, the current one set aside beneath
    /// it, still traced, its allocation unmoved: the one way a native borrows
    /// register slots (a storage kernel, a property query) without touching a
    /// running engine's. RUN gets the arguments' count; they start at 0.
    pub(crate) fn with_kernel_stack<T>(&mut self, args: &[Value], run: impl FnOnce(&mut Self, usize) -> T) -> T {
        self.mutator.stack.enter_kernel(args);
        let out = run(self, args.len());
        self.mutator.stack.leave_kernel();
        out
    }

    /// Run BODY outside any engine and, if it panics, put the VM back as it
    /// was, for a caller that goes on using it: a tool scoring a file, a test.
    ///
    /// The invariant: **a session never uses its VM after a panic.** A panic or
    /// `kill-emacs` ends it, and its VM with it, so nothing on the way in pays
    /// to be recoverable, and no frame restores anything as a panic crosses it.
    /// `tests/panic_boundary.rs` lists every `catch_unwind` that could reach a
    /// VM, and fails on a new one. What a panic left is
    /// dropped: suspended engines' state, root frames, holds; the bindings and
    /// handlers made since are popped, without their watchers, and no cleanup
    /// runs; what they owned (`romacs--post-gc-owned`, `inhibit-quit`, a job's
    /// claim) ends with them, and a variable whose watchers were running is
    /// trapped again (`Mutator::retrap`).
    ///
    /// # Errors
    /// The panic's payload, if BODY panicked.
    ///
    /// # Panics
    /// If an engine is running: a panic is caught outside any.
    pub fn catching<T>(&mut self, body: impl FnOnce(&mut Vm) -> T) -> std::thread::Result<T> {
        assert_eq!(self.mutator.running_engines, 0, "a panic is caught outside any engine");
        let mark = NestingMark {
            roots: self.mutator.external_roots.len(),
            holds: self.mutator.gc_holds,
            dynamic: self.mutator.dynamic.len(),
            retrap: self.mutator.retrap.len(),
            handlers: self.mutator.signal_handlers.len(),
            backtrace: self.mutator.backtrace.frames.len(),
            eval_depth: self.mutator.eval_depth,
            entries: self.mutator.entries,
            native_quit: self.mutator.native_quit,
            macro_record: self.macro_record.mark(),
        };
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(self)));
        if caught.is_err() {
            self.restore_nesting(&mark);
        }
        caught
    }
    fn restore_nesting(&mut self, mark: &NestingMark) {
        self.mutator.native_quit = mark.native_quit;
        // Unwind bindings while the backtrace still names them.
        let trapped = std::mem::take(&mut self.trapped);
        // REENTRY(unwind, clean): a caught panic's recovery (Vm::catching): watchers are set aside, so the restores run no Lisp; no heap Value is used after
        self.unwind(self.mutator.dynamic.len().saturating_sub(mark.dynamic));
        self.trapped = trapped;
        for base in self.mutator.retrap.drain(mark.retrap.min(self.mutator.retrap.len())..) { self.trapped.insert(base); }
        self.mutator.external_roots.truncate(mark.roots);
        self.mutator.gc_holds = mark.holds;
        self.mutator.signal_handlers.truncate(mark.handlers);
        self.mutator.backtrace.leave(mark.backtrace);
        self.mutator.eval_depth = mark.eval_depth;
        self.mutator.entries = mark.entries;
        self.macro_record.restore(&mark.macro_record);
        // Outside any engine, these are all at rest.
        self.mutator_rest.suspended.clear();
        // Frames point into the files `reset` drops.
        self.drop_frames(0);
        self.mutator.stack.reset();
        self.mutator.running_engines = 0;
        self.mutator.unwinding = 0;
        self.mutator.aftermath_runs = 0;
        self.mutator.rooted_write = false;
        self.mutator.deferred_writes.clear();
        self.mutator_rest.site_leaf = (0, 0);
        // A panic in a host wait drops its host, as it did when the wait
        // kept it on the native stack.
        self.ui.set(None, |ui| &mut ui.host_wait);
        // So does a panic inside a key read its activations (command_loop).
        self.reads = crate::command_loop::Reads::default();
        // A collection the panic stopped may have left the generations
        // false: a minor makes the old entries it reads again young for its
        // length, and a sweep stopped part way leaves old, clean survivors
        // naming young entries it did not reach. With everything promoted
        // no such edge is left; nothing is freed.
        self.promote_all();
    }
}

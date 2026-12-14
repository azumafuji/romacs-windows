//! Primitive declarations and lookup. `build.rs` collects `defsubr!` forms
//! from `src/prims/` into the name-sorted `GENERATED` table. Older subrs keep
//! their ordinals in `PRIMITIVES`. Both go through `descriptor`.
//!
//! `leaf` groups operations by subject. `dispatch` runs the generated
//! bodies, checks arity and turns faults into Lisp conditions.
//!
//! * A leaf receives `&mut Leaf` and returns `Out`. Allocation never collects.
//!   The engine checks the collection count in debug builds.
//! * A callback returns a `Step`. The engine traces the saved registers
//!   across Lisp calls and gives them back to a plain function pointer.
//! * A reader works under the engine's collection permission (`ReadCall`).
//! * Lisp loops over leaf cursors live in `lisp/vm/` (see `prims::PRELUDES`).
use super::*;

mod dispatch;
mod leaf;
mod legacy_arity;
mod lines;

pub(crate) use dispatch::{alias_now, call_native_watcher, clear_local_slot, land, native_watcher};
pub(crate) use lines::{line_beginning, line_end_after, line_motion};
pub(crate) use leaf::graphics::{IMAGE_ERROR_LOG, ImageEnv};
pub(crate) use leaf::inotify::{Record as InotifyRecord, records as inotify_records};
pub(crate) use leaf::agent_log::AgentLogs;
pub(crate) use leaf::browser_wait::BrowserWait;
pub(crate) use leaf::{
    CallOutput, CallSpec, Elements, FaceKey, FaceKeys, FaceProps, Kind, Leaf, LineLabels, NearParen,
    Shown, ShownKind, SyntaxOp, SyntaxOutcome, Target, TextSizeArgs, strerror,
};
#[cfg(test)]
pub(crate) use leaf::{NO_RUNS, RUN_CHARS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Result depends only on arguments; no observable writes. Stageable.
    Pure,
    /// Reads mutable world state (buffers, specials) but writes none.
    Reads,
    /// Mutates its arguments (setcar-like). Write-barrier candidate.
    MutatesArgs,
    /// Writes hidden global state (match data, current buffer, ...).
    Global,
}

/// Every way a leaf may fail. Each maps to GNU's condition AND data, so no
/// primitive formats a string that `route_escape` must later guess from.
pub(crate) enum Fault {
    /// `(wrong-type-argument PREDICATE VALUE)`, GNU `wrong_type_argument`.
    Wrong(&'static str, Value),
    /// Named boundary for strings that cannot be consumed as Unicode text.
    NotUnicode(Value),
    /// `(error MESSAGE)`, preserving the complete diagnostic.
    Error(String),
    /// Reader signals carry their own condition rather than generic errors.
    EndOfFile,
    ReadSyntax(String),
    /// A signal whose condition symbol and data list the body already built
    /// (the reader knows GNU's exact data); signalled as given.
    Signal(Value, Value),
    /// `(circular-list LIST)`.
    Circular(Value),
    /// `(args-out-of-range A)`, GNU `data.c:string-to-number`.
    Range1(Value),
    /// `(args-out-of-range A B)`, GNU `data.c:140`.
    Range(Value, Value),
    /// `(args-out-of-range A B C)`, GNU `data.c:146`.
    Range3(Value, Value, Value),
    /// `(void-function ORIGINAL-FUNCTION)`, GNU `eval.c:2752`.
    VoidFunction(Value),
    /// `(void-variable SYMBOL)`, GNU `data.c:1657`.
    VoidVariable(Value),
    /// `(cyclic-function-indirection SYMBOL)`, GNU `data.c:916`.
    CyclicFunctionIndirection(Value),
    /// `(cyclic-variable-indirection SYMBOL)`, GNU `eval.c:658`.
    CyclicVariableIndirection(Value),
    /// `(wrong-number-of-arguments FUNCTION COUNT)`, GNU `eval.c:3311`.
    WrongNumberOfArguments(Value, Value),
    /// `(setting-constant SYMBOL)`, GNU `data.c:908`.
    SettingConstant(Value),
    /// A variable watcher's signal, already raised and searched, waiting in
    /// `propagated_escape': the engine resumes it rather than signalling
    /// again, so handlers run once.
    Escape,
    /// Another turn holds this buffer (`turn_claims.rs`): the running turn,
    /// queued for it, parks at its primitive's entry and calls it again
    /// once the claim is its own (`Vm::call_generated`): the claim, then
    /// the id of the very buffer it writes, which may be an indirect one.
    Claim(u64, u64),
}
pub(crate) type Out = std::result::Result<Value, Fault>;

/// The variable slot holding the closure -> interactive-spec table.
pub(crate) const INTERACTIVE_TABLE: &str = "#:vm2-interactive-specs";
/// The echo area's current message (xdisp.c echo_area_buffer contents).
pub(crate) const ECHO_AREA_MESSAGE: &str = "#:vm2-echo-area-message";
/// Non-nil once an embedder renders the echo area (`Vm::set_echo_area_host`).
pub(crate) const ECHO_AREA_HOST: &str = "#:vm2-echo-area-host";
/// The echo-area message printing last made, which later prints extend.
pub(crate) const ECHO_AREA_PRINTED: &str = "#:vm2-echo-area-printed";
/// Lazy native root, traced and forwarded like INTERACTIVE_TABLE.
pub(crate) const FONT_ALTERNATIVE_FAMILIES: &str = "#:vm2-font-alternative-families";
/// xfaces.c Vface_alternative_font_registry_alist: staticpro'd, not a Lisp variable.
pub(crate) const FONT_ALTERNATIVE_REGISTRIES: &str = "#:vm2-font-alternative-registries";
/// The open display's font-objects, a vector `Display::font_objects` indexes:
/// traced as this slot's value, as GNU's font cache is.
pub(crate) const FONT_OBJECTS: &str = "#:vm2-font-objects";

/// A T2 continuation. A plain `fn` pointer: it cannot capture Rust state, so
/// the only Values it sees are the callback's result and the saved registers.
pub(crate) type Then = fn(&mut Leaf<'_>, Value, &[Value]) -> Next;
/// What a T2 body (or continuation) asks the engine to do next.
pub(crate) enum Step {
    /// Request collection at the engine's traced boundary, never inside a leaf.
    Collect,
    /// The command loop's idle collection there (`Vm::collect_garbage_until_key'):
    /// t when it collected, nil when held or abandoned for a key press.
    CollectIdle,
    /// Poll for collection, job memory, aftermath and quit (`threaded::poll_resume`).
    Safepoint,
    /// Continue a top-level walk under a fresh collection permission.
    ResumeLoad { unwinding: bool },
    RetryLoad,
    /// Return this value from the primitive.
    Done(Value),
    /// Establish non-unwinding signal handlers for the dynamic extent of BODY.
    Handle { body: Value, handlers: Vec<(Value, Value)> },
    /// Call `f` with `args` as an ordinary Lisp call, then run `then` with its
    /// value and `saved`. The engine copies `f`, `args` and `saved` into the
    /// continuation activation's registers before any wait point.
    Call {
        f: Value,
        args: Vec<Value>,
        then: Then,
        saved: Vec<Value>,
    },
    /// As `Call`, under PROTECT's guard (GNU's `internal_condition_case`, with
    /// a catch and a `handler-bind` as the Lisp forms would put them): a
    /// signal from `f` the guard catches unwinds to here and runs its
    /// `caught` with `(condition . data)` and `saved`, a throw to its tag its
    /// `thrown` with the value thrown. Every continuation, `then` after a
    /// normal return too, runs outside the guard.
    Protected {
        f: Value,
        args: Vec<Value>,
        protect: &'static Protect,
        saved: Vec<Value>,
    },
    /// From a continuation only: call `f` with the arguments its activation
    /// was called with, as they stand, after writing `value` to its saved
    /// register `register`, and run the same continuation after. Nothing is
    /// copied: a walk calling each member with the same arguments (a hook)
    /// changes one register a member.
    Again { f: Value, register: usize, value: Value },
    /// Wait for WAIT, then run `then` with what it woke with (`park::woke`)
    /// and `saved`. At an entry that may park (`Vm::may_park`), the engine
    /// leaves without unwinding and its turn waits off the native stack
    /// (`park.rs`); anywhere else it blocks in place.
    Park {
        /// Boxed: every step moves by value (`a_step_is_no_larger_than_a_call`).
        wait: Box<crate::quit::WaitRecord>,
        then: Then,
        saved: Vec<Value>,
    },
}
/// A protected call's continuations and its guard, a primitive's const
/// (`&CONST` is `'static`): `Step::Protected` stays the size of `Call`,
/// which every step moves.
pub(crate) struct Protect {
    pub(crate) guard: Guard,
    pub(crate) then: Then,
    pub(crate) caught: Then,
    pub(crate) thrown: Then,
    /// The call's `unwind-protect`, outside its guard: an escape the guard
    /// leaves runs this cleanup on its outcome, `(throw TAG VALUE)`,
    /// `(quit)` or `(error (CONDITION . DATA))` as `romacs-turn-end` takes
    /// it, and the saved registers. Its steps run as any continuation's;
    /// when the last is `Done` the escape goes on, unless one the cleanup
    /// made replaced it.
    pub(crate) unwound: Option<Then>,
    /// Eval depth and backtrace ownership for the call.
    pub(crate) frame: crate::step_call::CallFrame,
}
/// What a protected call establishes around its call, outermost first, as
/// `(catch TAG (condition-case nil (handler-bind-1 F '(t) BIND) CATCHES))`
/// would: a native call (`Step::Protected`) and an orchestration's
/// (`command_loop::call_to`) push it alike (`Vm::push_guard`).
#[derive(Clone, Copy)]
pub(crate) struct Guard {
    pub(crate) catches: Catches,
    /// A catch for this tag, outermost.
    pub(crate) tag: Option<crate::known::Known>,
    /// A `handler-bind` handler for every condition, innermost: called with
    /// the error object before anything unwinds.
    pub(crate) bind: Option<crate::known::Known>,
}
impl Guard {
    /// Nothing caught, bound or handled: a protected call for its
    /// `unwound` cleanup alone.
    pub(crate) const NONE: Guard = Guard { catches: Catches::Nothing, tag: None, bind: None };
}
/// The conditions a guard's condition case catches.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), expect(dead_code, reason = "no host guard catches t or `error' yet; protected_call_test does"))]
pub(crate) enum Catches {
    /// None: no condition case.
    Nothing,
    /// t: every signal, quit included (keyboard.c safe_run_hooks).
    Everything,
    /// `error' and its children.
    Errors,
    /// `(debug t)`: every signal, the debugger considered first
    /// (keyboard.c's C handler `error` of `command_loop`).
    DebugAll,
    /// `(debug quit)`.
    DebugQuit,
}
pub(crate) type Next = std::result::Result<Step, Fault>;

/// The three native entry signatures. Control primitives stay in the engine.
#[derive(Clone, Copy)]
pub(crate) enum Body {
    Leaf(LeafBody),
    Call(fn(&mut Leaf<'_>, &[Value]) -> Next),
    /// A primitive that reads, and so may call Lisp: orchestration over the
    /// VM under its engine's permission (`threaded_lend::read`).
    Reader(ReaderBody),
}
pub(crate) type LeafBody = fn(&mut Leaf<'_>, &[Value]) -> Out;
/// A reading primitive's body: its outcome goes to the call's frame, and it
/// returns whether it signalled.
pub(crate) type ReaderBody = for<'r, 'm, 'b, 'g> fn(ReadCall<'r, 'm, 'b, 'g>) -> bool;
/// A reading primitive's call (`Body::Reader`): orchestration over the VM
/// under GC. Its ARGC arguments stay in registers from START. OUT holds
/// the result (`land`), or TIMEOUT requests a wait without taking a key.
pub(crate) struct ReadCall<'r, 'm, 'b, 'g> {
    pub m: &'r mut crate::brand::Mx<'m, 'b, Vm>,
    pub gc: crate::brand::Gc<'g, 'b>,
    pub start: usize,
    pub argc: usize,
    pub out: &'r crate::gc::RootFrame,
    pub timeout: &'r mut Option<f64>,
}

/// The reading primitive at INDEX's body (`Body::Reader`).
pub(crate) fn reader_body(index: usize) -> ReaderBody {
    match descriptor(index) {
        Some(Descriptor::Generated(PrimDesc { body: Body::Reader(f), .. })) => *f,
        _ => unreachable!("a reading primitive (`generated_step`)"),
    }
}

pub(crate) struct PrimDesc {
    pub name: &'static str,
    pub min: usize,
    pub max: Option<usize>,
    pub effect: Effect,
    pub file: &'static str,
    pub line: u32,
    pub body: Body,
}

impl PrimDesc {
    fn accepts(&self, argc: usize) -> bool {
        argc >= self.min && self.max.is_none_or(|max| argc <= max)
    }
}

#[cfg(test)]
thread_local! {
    /// The symbols this thread's primitives have found by name (`Leaf::intern`).
    static NAME_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// The symbols this thread's primitives have found by name so far.
#[cfg(test)]
pub(crate) fn name_lookups() -> usize {
    NAME_LOOKUPS.with(std::cell::Cell::get)
}

/// The stretches SPECS, a list, make in WINDOW's header or mode line
/// (Leaf::band_stretches).
pub(crate) fn band_stretches(vm: &mut Vm, window: Value, specs: Value) -> std::result::Result<Vec<Option<romacs_layout_input::StretchWidth>>, Fault> {
    Leaf::new(vm).band_stretches(window, specs)
}

/// The display elements WINDOW shows of its buffer from FROM, a line
/// start, to TO, as a host paints them (Leaf::window_shown_elements).
pub(crate) fn window_shown_elements(vm: &mut Vm, window: Value, from: i64, to: i64) -> std::result::Result<Elements, Fault> {
    Leaf::new(vm).window_shown_elements(window, from, to)
}

/// What `type-of` names V, for Rust with no leaf of its own (a seed's
/// refusals, `frozen/seed.rs`); a record by its kind alone.
pub(crate) fn type_name(vm: &mut Vm, v: Value) -> &'static str {
    let kind = Leaf::new(vm).kind(v);
    kind.type_name().map_or(if kind == Kind::Record { "record" } else { "object" }, crate::known::Known::name)
}

pub(crate) fn window_text_shows_glyphs(vm: &mut Vm, window: Value, from: usize, to: usize) -> std::result::Result<bool, Fault> {
    Leaf::new(vm).window_text_shows_glyphs(window, from, to)
}

/// The line numbers WINDOW shows from position FIRST (`Leaf::window_line_numbers`).
pub(crate) fn window_line_numbers(vm: &mut Vm, window: Value, first: i64) -> std::result::Result<Option<LineLabels>, Fault> {
    Leaf::new(vm).window_line_numbers(window, first)
}

/// The first position from POS before END where redisplay calls
/// `fontification-functions` in the current buffer as WINDOW shows it,
/// PAST the stretch a call at POS left as it was (`Leaf::fontify_next`).
pub(crate) fn fontify_next(vm: &mut Vm, window: Value, pos: i64, end: i64, past: bool) -> std::result::Result<Option<i64>, Fault> {
    Leaf::new(vm).fontify_next(window, pos, end, past)
}

/// The current buffer's `point-max`.
pub(crate) fn point_max(vm: &mut Vm) -> std::result::Result<i64, Fault> {
    Ok(Leaf::new(vm).buffer_shape()?.zv)
}

/// The effective `text-quoting-style' (Leaf::text_quoting_style).
pub(crate) fn text_quoting_style(vm: &mut Vm) -> std::result::Result<&'static str, Fault> {
    Leaf::new(vm).text_quoting_style()
}

/// Realize C-initialized coding variables before their first Lisp observation.
/// Like the charset slot hook, this preserves allocation-free VM construction.
pub(crate) fn initialize_coding_slot(vm: &mut Vm, name: &str) {
    if matches!(name, "coding-system-list" | "coding-system-alist" | "coding-category-list")
        || name.starts_with("coding-category-")
    {
        assert!(Leaf::new(vm).coding_init().is_ok(), "coding seed initialization failed");
    }
}

/// GNU's CHECK_* macros as types: the parameter type IS the check, so arity,
/// coercion and the signalled predicate are declared, never re-implemented.
pub(crate) trait Arg: Sized {
    fn check(cx: &Leaf<'_>, v: Value) -> std::result::Result<Self, Fault>;
}
impl Arg for Value {
    #[inline(always)]
    fn check(_: &Leaf<'_>, v: Value) -> std::result::Result<Self, Fault> {
        Ok(v)
    }
}
/// A fixnum argument checked with the `integerp` predicate.
pub(crate) struct Integer(pub i64);
impl Arg for Integer {
    #[inline(always)]
    fn check(_: &Leaf<'_>, v: Value) -> std::result::Result<Self, Fault> {
        v.integer_value()
            .map(Integer)
            .ok_or_else(|| Fault::Wrong("integerp", v))
    }
}

/// Declare required arguments, then `; optional a: Ty, b: Ty`, then
/// `; rest args` (MANY). Omitted optional arguments are checked as nil;
/// rest is an uncoerced `&[Value]`. Both suffixes work with T1 and `-> Step` T2.
/// Arity and the adapter's left-to-right checks are derived from the signature.
macro_rules! defsubr {
    // Either tier's body may declare an expected lint, `#[expect(LINT,
    // reason = "...")]`: one that cannot fail, say.
    (name = $name:literal, gnu = $gnu:literal, effect = $eff:ident,
     $(#[$meta:meta])? fn $id:ident ($($params:tt)*) -> Step $body:block) => {
        $crate::prim::defsubr!(@emit $name, $gnu, $eff, Call, Next, [$($meta)?], $id, ($($params)*), $body);
    };
    // A reading primitive: the header gives its arity, and its arguments
    // stay in the engine's registers (`ReadCall`), for its leaves to read.
    (name = $name:literal, gnu = $gnu:literal, effect = $eff:ident,
     fn $id:ident ($cx:ident $(, $arg:ident : $ty:ty)* $(; optional $($opt:ident : $oty:ty),+)? $(,)?) -> Reader $body:block) => {
        pub(crate) fn $id($cx: $crate::prim::ReadCall<'_, '_, '_, '_>) -> bool $body
        #[allow(non_snake_case)]
        pub(crate) mod $id {
            pub(crate) const DESC: $crate::prim::PrimDesc = $crate::prim::PrimDesc {
                name: $name,
                min: [stringify!($cx), $(stringify!($arg)),*].len() - 1,
                max: Some([stringify!($cx), $(stringify!($arg),)* $($(stringify!($opt)),+)?].len() - 1),
                effect: $crate::prim::Effect::$eff,
                file: file!(),
                line: line!(),
                body: $crate::prim::Body::Reader(super::$id),
            };
        }
    };
    (name = $name:literal, gnu = $gnu:literal, effect = $eff:ident,
     $(#[$meta:meta])? fn $id:ident ($($params:tt)*) $body:block) => {
        $crate::prim::defsubr!(@emit $name, $gnu, $eff, Leaf, Out, [$($meta)?], $id, ($($params)*), $body);
    };
    (@max $count:expr) => { Some($count) };
    (@max $count:expr, $rest:ident) => { None };
    (@emit $name:literal, $gnu:literal, $eff:ident, $tier:ident, $out:ident, [$($meta:meta)?], $id:ident,
     ($cx:ident $(, $arg:ident : $ty:ty)*
      $(; optional $($opt:ident : $oty:ty),+)? $(; rest $rest:ident)? $(,)?), $body:block) => {
        $(#[$meta])?
        #[allow(unused_variables, unused_mut)]
        pub(crate) fn $id($cx: &mut $crate::prim::Leaf<'_> $(, $arg: $ty)*
            $($(, $opt: $oty)+)? $(, $rest: &[Value])?) -> $crate::prim::$out $body
        #[allow(non_snake_case)]
        pub(crate) mod $id {
            use super::*;
            pub(crate) const DESC: $crate::prim::PrimDesc = $crate::prim::PrimDesc {
                name: $name,
                min: [stringify!($cx), $(stringify!($arg)),*].len() - 1,
                max: $crate::prim::defsubr!(@max
                    [stringify!($cx), $(stringify!($arg),)* $($(stringify!($opt)),+)?].len() - 1
                    $(, $rest)?),
                effect: $crate::prim::Effect::$eff,
                file: file!(),
                line: line!(),
                body: $crate::prim::Body::$tier(adapter),
            };
            #[allow(unused_mut, unused_variables, unused_assignments)]
            fn adapter(cx: &mut $crate::prim::Leaf<'_>, args: &[Value]) -> $crate::prim::$out {
                let mut i = 0;
                $( let $arg = <$ty as $crate::prim::Arg>::check(cx, args[i])?; i += 1; )*
                $($( let $opt = <$oty as $crate::prim::Arg>::check(
                    cx, args.get(i).copied().unwrap_or(Value::NIL))?; i += 1; )+)?
                $(let $rest = args.get(i..).unwrap_or(&[]);)?
                super::$id(cx $(, $arg)* $($(, $opt)+)? $(, $rest)?)
            }
        }
    };
}
pub(crate) use defsubr;

#[path = "prims/mod.rs"]
pub(crate) mod prims;

include!(concat!(env!("OUT_DIR"), "/generated_prims.rs"));
include!(concat!(env!("OUT_DIR"), "/variable_sites.rs"));

/// The single ordinal lookup boundary for legacy and generated subrs.
#[derive(Clone, Copy)]
pub(crate) enum Descriptor {
    Legacy(&'static str, Primitive),
    Generated(&'static PrimDesc),
}
impl Descriptor {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Legacy(name, _) => name,
            Self::Generated(d) => d.name,
        }
    }
    // Traversal kernels specialize a legacy descriptor at compile time. Keep
    // this projection inline across gate-profile codegen units so their next
    // handler remains a sibling call (traversal's bounded-stack regression).
    #[inline(always)]
    pub(crate) fn legacy(self) -> Option<Primitive> {
        match self {
            Self::Legacy(_, p) => Some(p),
            Self::Generated(_) => None,
        }
    }
}
#[inline(always)]
pub(crate) fn descriptor(index: usize) -> Option<Descriptor> {
    if index < PRIMITIVES.len() {
        let &(name, p) = PRIMITIVES.get(index)?;
        Some(Descriptor::Legacy(name, p))
    } else {
        GENERATED
            .get(index - PRIMITIVES.len())
            .map(Descriptor::Generated)
    }
}
pub(crate) fn legacy(v: Value) -> Option<Primitive> {
    descriptor(v.index_if(6)?)?.legacy()
}

pub(crate) fn arity(value: Value) -> Option<(usize, Option<usize>)> {
    Some(match descriptor(value.index_if(6)?)? {
        Descriptor::Legacy(_, primitive) => legacy_arity::arity(primitive),
        Descriptor::Generated(desc) => (desc.min, desc.max),
    })
}

/// The subr, legacy or generated, named NAME (no two share a name, which
/// the index checks as it is built): how
/// Rust names a subr it calls, and how a code graph's subrs cross to
/// another VM (`frozen/code.rs`).
pub(crate) fn subr_named(name: &str) -> Option<Value> {
    // Built once from the static descriptors and never written again, so
    // every mutator can read it.
    static BY_NAME: std::sync::OnceLock<rustc_hash::FxHashMap<&'static str, usize>> = std::sync::OnceLock::new();
    let by_name = BY_NAME.get_or_init(|| {
        let mut by_name = rustc_hash::FxHashMap::default();
        for (i, d) in (0..count()).filter_map(|i| Some((i, descriptor(i)?))) {
            let earlier = by_name.insert(d.name(), i);
            assert!(earlier.is_none(), "two subrs are named {}", d.name());
        }
        by_name
    });
    by_name.get(name).map(|&i| Value::reference(i, 6))
}

pub(crate) fn name(v: Value) -> Option<&'static str> {
    Some(descriptor(v.index_if(6)?)?.name())
}
pub(crate) fn count() -> usize {
    PRIMITIVES.len() + GENERATED.len()
}
pub(crate) fn legacy_value(p: Primitive) -> Option<Value> {
    (0..PRIMITIVES.len())
        .find(|&i| descriptor(i).and_then(Descriptor::legacy) == Some(p))
        .map(|i| Value::reference(i, 6))
}

/// Tag-6 payloads at or above `PRIMITIVES.len()` name generated primitives.
#[inline(always)]
pub(crate) fn generated(v: Value) -> Option<&'static PrimDesc> {
    match descriptor(v.index_if(6)?)? {
        Descriptor::Generated(d) => Some(d),
        _ => None,
    }
}

/// The most arguments a leaf takes on the site path.
pub(crate) const LEAF_ARGUMENTS: usize = 8;

/// Leaves that write and still run with no activation, audited: they run no
/// Lisp, read no frame and do not collect. `intern' may make a symbol;
/// `romacs--timer-stop-idle' ends idleness, once or twice a key; the point
/// motions (prims/point_motion.rs) and `goto-char' write only point, and `set-buffer' only
/// the current buffer's cell (or makes `*scratch*').
pub(crate) const SITE_WRITERS: &[&str] = &["intern", "intern-soft", "romacs--timer-stop-idle",
    "forward-char", "backward-char", "forward-line", "beginning-of-line", "end-of-line", "set-buffer", "goto-char"];

/// Whether a call site may run D with ARGC arguments and no activation:
/// nothing can see the missing frame. Stack readers are `Step' primitives
/// (`stack_readers_keep_their_frame'), and Lisp the leaf reaches records the
/// frame first (`Vm::record_site_leaf'). A leaf that writes is kept out
/// unless it is one of `SITE_WRITERS', which were audited for this.
pub(crate) fn site_leaf(d: &PrimDesc, argc: usize) -> Option<LeafBody> {
    let Body::Leaf(f) = d.body else { return None };
    let audited =
        matches!(d.effect, Effect::Pure | Effect::Reads) || SITE_WRITERS.contains(&d.name);
    (audited && d.accepts(argc) && argc <= LEAF_ARGUMENTS).then_some(f)
}

#[cfg(test)]
mod leaf_tests;
#[cfg(test)]
mod quit_reach_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod site_leaf_tests {
    /// `site_leaf' runs Pure and Reads leaves and `SITE_WRITERS' with no
    /// activation, so none of them may read the stack: such a primitive is a
    /// `Step' one.
    #[test]
    fn stack_readers_keep_their_frame() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/prims");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            for form in text.split("defsubr! {").skip(1) {
                let header = form.split('{').next().unwrap();
                let quiet = header.contains("effect = Pure") || header.contains("effect = Reads")
                    || super::SITE_WRITERS.iter().any(|name| header.contains(&format!("name = \"{name}\"")));
                let reads_stack = form.split("defsubr!").next().unwrap().split("\n}}").next().unwrap()
                    .contains("cx.backtrace") || form.split("\n}}").next().unwrap().contains("cx.inspect_frames");
                assert!(!(quiet && reads_stack && !header.contains("-> Step")),
                    "{}: a stack reader must be a Step primitive: {}", path.display(), header.trim());
            }
        }
    }
}

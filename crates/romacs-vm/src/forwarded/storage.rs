//! Map names to native storage and read and trace its values.
//! Each kind is numbered independently in `C_VARIABLES` order.

use super::{C_VARIABLES, Forwarded, Fwd, Init, Kind, StreamClass};
use crate::{HashMap, Value};

impl Default for Forwarded {
    fn default() -> Self {
        let mut store = Forwarded {
            objects: vec![],
            fundamental_mode_name: Value::UNBOUND,
            unbound_symbol: Value::UNBOUND,
            bools: vec![],
            ints: vec![],
            eval_limit_index: 0,
            eval_limit_symbol: usize::MAX,
            eval_limit_fast: 0,
            collection_epoch: 0,
            gc_cons: (0, 0),
            gc_done: (0, 0),
            defaults: vec![],
            object_vars: vec![],
            buffer_vars: vec![],
        };
        for (index, var) in C_VARIABLES.iter().enumerate() {
            store.add_variable(index, var.kind);
        }
        store.eval_limit_index = Self::integer_index("max-lisp-eval-depth");
        let initial_limit = store.eval_limit();
        store.eval_limit_fast = if initial_limit >= 100 { initial_limit.cast_unsigned() } else { 0 };
        let (Some(Fwd::Int(threshold)), Some(Fwd::Obj(percentage))) = (Forwarded::lookup("gc-cons-threshold"), Forwarded::lookup("gc-cons-percentage")) else { unreachable!() };
        store.gc_cons = (threshold as usize, percentage as usize);
        let (Some(Fwd::Int(done)), Some(Fwd::Obj(elapsed))) = (Forwarded::lookup("gcs-done"), Forwarded::lookup("gc-elapsed")) else { unreachable!() };
        store.gc_done = (done as usize, elapsed as usize);
        store
    }
}

/// Where each forwarded variable's storage is, by name: its kind's
/// storage, numbered in table order. A function of `C_VARIABLES` alone, so
/// each process builds it for itself and no world image holds it.
static PLACES: std::sync::LazyLock<HashMap<&'static str, Fwd>> = std::sync::LazyLock::new(|| {
    let mut counts = [0u16; 5];
    let mut next = |kind: usize| {
        counts[kind] += 1;
        counts[kind] - 1
    };
    C_VARIABLES.iter().map(|var| {
        let fwd = match var.kind {
            Kind::Lisp(_) => Fwd::Obj(next(0)),
            Kind::Bool(_) => Fwd::Bool(next(1)),
            Kind::Int(_) => Fwd::Int(next(2)),
            Kind::PerBuffer { .. } => Fwd::Buffer(next(3)),
            Kind::Stream(_) => Fwd::Stream(next(4)),
        };
        (var.name, fwd)
    }).collect()
});

/// The class of each stream cell, by its `Fwd::Stream` index: a function of
/// `C_VARIABLES` alone.
static STREAM_CLASSES: std::sync::LazyLock<Vec<StreamClass>> = std::sync::LazyLock::new(|| {
    C_VARIABLES.iter().filter_map(|var| match var.kind { Kind::Stream(class) => Some(class), _ => None }).collect()
});

/// The GNU class of stream cell I.
pub(crate) fn stream_class(i: u16) -> StreamClass {
    STREAM_CLASSES[usize::from(i)]
}

/// `debug-on-next-call`'s index among the boolean variables.
pub(super) static NEXT_CALL: std::sync::LazyLock<u16> = std::sync::LazyLock::new(|| {
    let Some(Fwd::Bool(at)) = Forwarded::lookup("debug-on-next-call") else { unreachable!("debug-on-next-call is a forwarded boolean") };
    at
});

impl Forwarded {
    /// Allocate each global in the order `PLACES` assigns its index.
    fn add_variable(&mut self, index: usize, kind: Kind) {
        match kind {
            Kind::Lisp(_) => {
                self.objects.push(Value::UNBOUND);
                self.object_vars.push(index);
            }
            Kind::Bool(b) => self.bools.push(b),
            Kind::Int(n) => self.ints.push(n),
            Kind::PerBuffer { .. } => {
                self.defaults.push(Value::UNBOUND);
                self.buffer_vars.push(index);
            }
            Kind::Stream(_) => {}
        }
    }

    fn integer_index(name: &str) -> usize {
        let Some(Fwd::Int(i)) = Self::lookup(name) else { panic!("not a forwarded integer: {name}") };
        i as usize
    }

    /// FWD's value where its storage alone gives it: a Boolean, an
    /// integer, an object once its initial value is made.
    #[inline]
    pub(crate) fn stored(&self, fwd: Fwd) -> Option<Value> {
        match fwd {
            Fwd::Bool(i) => Some(Value::from_bool(self.bools[i as usize])),
            Fwd::Int(i) => Value::integer(self.ints[i as usize]).ok(),
            Fwd::Obj(i) => Some(self.objects[i as usize]).filter(|&value| value != Value::UNBOUND),
            Fwd::Buffer(_) | Fwd::Stream(_) | Fwd::Tracked(_) => None,
        }
    }
    /// The evaluator's direct read (`global_now` in threaded/cold.rs) takes an object or
    /// Boolean built-in's value, UNBOUND for every other kind and for an
    /// initial value not yet made, which the variable's own path reads.
    #[inline(always)]
    #[expect(clippy::inline_always, reason = "a dispatch handler's read: a call would break its tail jump (threaded::dispatch_tests)")]
    pub(crate) fn read_now(&self, fwd: Fwd) -> Value {
        match fwd {
            Fwd::Obj(i) => self.objects[i as usize],
            Fwd::Bool(i) => Value::from_bool(self.bools[i as usize]),
            _ => Value::UNBOUND,
        }
    }
    #[inline(always)]
    pub(crate) fn eval_limit(&self) -> i64 { self.ints[self.eval_limit_index] }
    pub(crate) fn debug_on_next_call(&self) -> bool { self.bools[*NEXT_CALL as usize] }
    /// GNU `do_debug_on_call`'s `debug_on_next_call = 0`, no watchers; the
    /// caller rearms the hooks.
    pub(crate) fn clear_debug_on_next_call(&mut self) { self.bools[*NEXT_CALL as usize] = false; }
    pub(crate) fn gc_cons_threshold(&self) -> i64 { self.ints[self.gc_cons.0] }
    /// `gc-cons-percentage`: its value, or its initial float before Lisp
    /// first reads it (initial values are materialized lazily).
    pub(crate) fn gc_cons_percentage(&self) -> std::result::Result<Value, f64> {
        let value = self.objects[self.gc_cons.1];
        if value != Value::UNBOUND {
            return Ok(value);
        }
        match C_VARIABLES[self.object_vars[self.gc_cons.1]].kind {
            Kind::Lisp(Init::Float(initial)) => Err(initial),
            _ => unreachable!("gc-cons-percentage starts as a float"),
        }
    }
    /// Direct C-global integer access, without constructing a Lisp Value.
    pub(crate) fn integer(&self, name: &str) -> i64 {
        self.ints[Self::integer_index(name)]
    }
    #[inline]
    pub(crate) fn set_int(&mut self, index: usize, value: i64) {
        self.ints[index] = value;
        if index == self.eval_limit_index {
            self.eval_limit_fast = if value >= 100 && self.eval_limit_symbol == usize::MAX {
                value.cast_unsigned()
            } else {
                0
            };
        }
    }
    pub(crate) fn set_multiple_frames(&mut self, multiple: bool) {
        if let Some(Fwd::Bool(i)) = Self::lookup("multiple-frames") { self.bools[i as usize] = multiple; }
    }
    pub(crate) fn set_integer(&mut self, name: &str, value: i64) {
        self.set_int(Self::integer_index(name), value);
    }
    pub(crate) fn names() -> impl Iterator<Item = &'static str> {
        C_VARIABLES.iter().map(|v| v.name)
    }
    pub(crate) fn lookup(name: &str) -> Option<Fwd> { PLACES.get(name).copied() }
    /// Every collector-visible Value held outside value cells and buffers.
    pub(crate) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        visit(&mut self.fundamental_mode_name);
        visit(&mut self.unbound_symbol);
        for v in self.objects.iter_mut().chain(self.defaults.iter_mut()) {
            visit(v);
        }
    }
    #[cfg(test)]
    pub(crate) fn object(&self, fwd: Fwd) -> Value {
        match fwd {
            Fwd::Obj(i) => self.objects[i as usize],
            Fwd::Buffer(i) => self.defaults[i as usize],
            _ => Value::NIL,
        }
    }
}

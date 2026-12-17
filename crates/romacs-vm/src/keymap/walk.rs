//! keymap.c `lookup_key_1` with `access_keymap_1` and `get_keyelt` as one
//! resumable cursor.  A menu item's `:filter` is called where the walk meets
//! it, each time it meets it, and the walk goes on from that exact place
//! with the result: over the live maps, whose tails it reads again after
//! the call, and over the live key sequence, whose events it reads as it
//! reaches them.  Between a filter's call and its result the walk is only
//! its `values`, which its driver keeps rooted (a T2 continuation's saved
//! registers), so the collector may move what it holds.
use super::{Decoded, Element};
use crate::{Result, Value, Vm};
use crate::known::Known;

#[cfg(test)]
thread_local! {
    /// The walks this thread has begun (`walk_keys`), for tests that count a
    /// key's lookups.
    pub(crate) static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where a walk stopped.
#[derive(Clone, Copy)]
pub(crate) enum Walked {
    /// The binding of the key sequence, or the count of its events that
    /// run past a non-prefix (`lookup-key`'s answer).
    Done(Value),
    /// A menu item's FILTER to call on OBJECT; the walk resumes with the
    /// result, or nil when the filter signals (`menu_item_eval_property`).
    Filter { filter: Value, object: Value },
}

const FILTER_ERROR: &str = "keymap menu filter must be evaluated";

impl Walked {
    #[inline]
    fn native(self, filter_error: &str) -> Result<Value> {
        match self {
            Self::Done(binding) => Ok(binding),
            Self::Filter { .. } => Err(filter_error.into()),
        }
    }
}

/// How a frame's answer reaches the frame below it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Return {
    /// It is the binding of the event (`lookup_key_1`).
    Event,
    /// It is the binding of an embedded keymap, an entry of the map below.
    Embedded,
    /// It is the parent's binding, composed with the prefixes below.
    Parent,
}
const RETURNS: [Return; 3] = [Return::Event, Return::Embedded, Return::Parent];

/// What the frame needs the walk to do before it can read another entry.
enum Scan {
    End,
    Binding(Value),
    /// The new frame starts just past the nested map's `keymap` symbol.
    Enter { tail: Value, returns: Return },
}

/// What a definition being unwrapped (`get_keyelt`) is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    /// The binding of the top frame's entry at `tail`.
    Binding,
    /// The top frame's default binding, its answer.
    Fallback,
}
const PENDINGS: [Pending; 3] = [Pending::None, Pending::Binding, Pending::Fallback];

/// One `access_keymap_1` over a keymap's list.
struct Frame {
    /// The cons whose entry is at hand.
    tail: Value,
    /// `retval`: the first binding found, which a later one only replaces
    /// when it was nil.
    found: Option<Value>,
    /// The prefix keymaps found, in order, which compose.
    prefixes: Vec<Value>,
    /// `t_binding`: the first default binding met.
    fallback: Option<Value>,
    /// `t_ok`: whether a default binding may still be taken, which the
    /// first one taken ends, and which embedded maps and the parent inherit.
    t_ok: bool,
    inherit: bool,
    returns: Return,
    /// Entries visited, against a circular list.
    steps: usize,
}
const FRAME_VALUES: usize = 10;
const HEADER_VALUES: usize = 9;
/// How deep embedded keymaps and parents nest.
const DEPTH: usize = 64;

impl Frame {
    /// Keep the cursor local until a binding or nested map stops the scan.
    /// Save its cons so a filter can replace the cdr before we advance.
    fn scan(&mut self, vm: &mut Vm, event: Value, keymap: Value, limit: usize) -> Result<Scan> {
        let (mut tail, mut steps) = (self.tail, self.steps);
        let symbol = event.tag_is(7);
        let stop = loop {
            // Skip private pairs that cannot bind a symbol. Leave defaults,
            // nested maps and conses outside the private table to the full scan.
            if symbol {
                while steps <= limit {
                    let Some((entry, next)) = vm.private_cons(tail) else { break };
                    let Some((key, _)) = vm.private_cons(entry) else { break };
                    if key == event || key == keymap || key == Value::TRUE { break; }
                    tail = next;
                    steps += 1;
                    // Keep short maps and early matches allocation-free.
                    if steps == 32 && self.steps == 0 && steps < limit {
                        let (rest, skipped) = vm.skip_keymap_pairs(tail, event, keymap, limit - steps);
                        tail = rest;
                        steps += skipped;
                    }
                }
            }
            if steps > limit { return Err("circular keymap".into()); }
            if tail == Value::NIL { break Scan::End; }
            steps += 1;
            if !tail.tag_is(3) {
                tail = vm.resolve_keymap_as(tail, keymap).ok_or("keymap parent required")?;
            }
            let (entry, next) = vm.cons_pair(tail)?;
            if let Some(stop) = self.visit(vm, event, keymap, entry, next)? { break stop; }
            tail = next;
        };
        self.tail = tail;
        self.steps = steps;
        Ok(stop)
    }

    /// What stops the scan at this entry, or None to continue at NEXT.
    #[inline]
    fn visit(&mut self, vm: &Vm, event: Value, keymap: Value, entry: Value, next: Value) -> Result<Option<Scan>> {
        let element = if entry == keymap {
            // With no binding, continue into the parent in this frame.
            // Only prefixes need a separate frame to compose with it.
            if !self.inherit || self.found == Some(Value::NIL) { return Ok(Some(Scan::End)); }
            if self.found.is_some() { return Ok(Some(Scan::Enter { tail: next, returns: Return::Parent })); }
            None
        } else if entry.tag_is(3) {
            let (key, value) = vm.cons_pair(entry)?;
            if key == keymap { return Ok(Some(Scan::Enter { tail: value, returns: Return::Embedded })); }
            vm.keymap_pair_binding(key, value, event, self.found.is_none())
        } else if let Some(map) = vm.resolve_keymap_as(entry, keymap) {
            return Ok(Some(Scan::Enter { tail: vm.cons_pair(map)?.1, returns: Return::Embedded }));
        } else {
            vm.keymap_object_binding(entry, event)?
        };
        match element {
            Some(Element::Binding(value)) => return Ok(Some(Scan::Binding(value))),
            Some(Element::Default(value)) if self.t_ok => {
                self.fallback = Some(value);
                self.t_ok = false;
            }
            _ => {}
        }
        Ok(None)
    }
}

/// The key sequence a walk reads: a Lisp string or vector, or for a native
/// caller up to two events held here, off the Lisp heap.
#[derive(Clone, Copy)]
enum Keys {
    Lisp(Value),
    Inline([Value; 2]),
}

/// A meta character being looked up as `access_keymap_1` does: first its
/// ESC in MAP, then BASE in the keymap ESC binds, or else only MAP's
/// default binding.
#[derive(Clone, Copy)]
struct Meta {
    base: Value,
    map: Value,
}

/// A `lookup-key` walk in progress (`Vm::key_walk`).
pub(crate) struct KeyWalk {
    /// The effective key sequence and its length, read once at the start.
    keys: Keys,
    length: usize,
    /// The index of the key's next event to read and, in a string, that
    /// event's byte while no Lisp has run since the last read (an executable
    /// image's string, which never changes, keeps it across callbacks).
    next: usize,
    byte: Option<usize>,
    /// The meta character the frames are looking up, its ESC first.
    meta: Option<Meta>,
    /// The event the frames look up.
    event: Value,
    defaults: bool,
    frames: Vec<Frame>,
    pending: Pending,
    /// The symbol `keymap` and the list limit, read again with the values.
    keymap: Value,
    limit: usize,
}

/// Where a step leaves the walk: `Some` when it stops.
type Step = Result<Option<Walked>>;

fn count(n: usize) -> Value {
    Value::integer(i64::try_from(n).unwrap_or(i64::MAX)).unwrap_or(Value::NIL)
}
fn counted(value: Value) -> usize {
    value.index_value().unwrap_or(0)
}

/// A direct binding or an embedded map's answer of t means explicit nil.
fn explicit_binding(value: Value) -> Value {
    if value == Value::TRUE { Value::NIL } else { value }
}

impl Vm {
    /// The walk of KEY in MAP with default bindings when DEFAULTS, run to its
    /// answer or to the first filter it must call.
    pub(crate) fn key_walk(&mut self, map: Value, key: Value, defaults: bool) -> Result<(KeyWalk, Walked)> {
        let length = self.key_length(key)?;
        self.walk_keys(map, Keys::Lisp(key), length, defaults)
    }
    fn walk_keys(&mut self, map: Value, keys: Keys, length: usize, defaults: bool) -> Result<(KeyWalk, Walked)> {
        #[cfg(test)]
        WALKS.with(|walks| walks.set(walks.get() + 1));
        let mut walk = KeyWalk::new(self, keys, length, defaults);
        // lookup_key_1: a cons is searched as it is, so a list of keymaps
        // acts as their composition; nil is an empty keymap.
        let is_list = map == Value::NIL || map.tag_is(3);
        if length == 0 && is_list { return Ok((walk, Walked::Done(map))); }
        let map = match self.resolve_keymap(map) {
            Some(map) => map,
            None if is_list => self.keymap_cons(walk.keymap, map),
            None => return Err("keymap required".into()),
        };
        if length == 0 { return Ok((walk, Walked::Done(map))); }
        walk.begin_event(self, map)?;
        let walked = walk.run(self)?;
        Ok((walk, walked))
    }
    /// `key_walk` of the EVENTS (one or two) held off the heap, as the key
    /// reader follows one event or looks up `[remap COMMAND]`.
    pub(crate) fn key_walk_events(&mut self, map: Value, events: &[Value], defaults: bool) -> Result<(KeyWalk, Walked)> {
        let held = [events.first().copied().unwrap_or(Value::NIL), events.get(1).copied().unwrap_or(Value::NIL)];
        self.walk_keys(map, Keys::Inline(held), events.len().min(2), defaults)
    }
    /// WALK, stopped at a filter, resumed with the filter's RESULT.
    pub(crate) fn key_walk_resume(&mut self, walk: &mut KeyWalk, result: Value) -> Result<Walked> {
        let pending = std::mem::replace(&mut walk.pending, Pending::None);
        if pending == Pending::None { return Err("keymap walk resumed with no filter called".into()); }
        match walk.unwrap(self, result, pending)? {
            Some(walked) => Ok(walked),
            None => walk.run(self),
        }
    }
    /// `access_keymap` for `define-key`, which calls no Lisp: EVENT's
    /// binding in MAP, nil when unbound, with MAP's parents when INHERIT and
    /// default bindings when DEFAULTS; an error at a menu item's filter.
    pub(super) fn keymap_access(&mut self, map: Value, event: Value, inherit: bool, defaults: bool) -> Result<Value> {
        let mut walk = KeyWalk::new(self, Keys::Inline([Value::NIL; 2]), 0, defaults);
        walk.event = event;
        walk.push(self.cons_pair(map)?.1, inherit, defaults, Return::Event)?;
        walk.run(self)?.native("keymap menu filter must be evaluated (Romacs VM define-key does not)")
    }
    /// KEY's binding in MAP for a caller that must not run Lisp: an error
    /// when a menu item's filter would have to run.
    pub(crate) fn key_lookup_native(&mut self, map: Value, key: Value, defaults: bool) -> Result<Value> {
        self.key_walk(map, key, defaults)?.1.native(FILTER_ERROR)
    }
    /// `key_lookup_native` of the EVENTS (one or two), held off the heap.
    pub(super) fn key_lookup_events(&mut self, map: Value, events: &[Value], defaults: bool) -> Result<Value> {
        self.key_walk_events(map, events, defaults)?.1.native(FILTER_ERROR)
    }
}

impl KeyWalk {
    fn new(vm: &mut Vm, keys: Keys, length: usize, defaults: bool) -> Self {
        Self { keys, length, next: 0, byte: None, meta: None, event: Value::NIL, defaults, frames: Vec::new(), pending: Pending::None,
               keymap: vm.known_symbol(Known::Keymap), limit: vm.list_limit() }
    }
    /// The walk as values for its driver to root, its prefixes as lists.
    pub(crate) fn values(&self, vm: &mut Vm) -> Vec<Value> {
        let pending = PENDINGS.iter().position(|p| *p == self.pending).unwrap_or(0);
        // A native caller's events never wait on a filter; were they to, they
        // would wait as the vector they stand for.
        let key = match self.keys {
            Keys::Lisp(key) => key,
            Keys::Inline(events) => vm.allocate_object(crate::data::Object::Vector(events[..self.length].to_vec())),
        };
        let (meta_base, meta_map) = self.meta.map_or((Value::NIL, Value::NIL), |meta| (meta.base, meta.map));
        let mut values = vec![key, count(self.length), count(self.next), meta_base, meta_map,
                              self.event, Value::from_bool(self.defaults), count(pending), self.byte.map_or(Value::NIL, count)];
        for frame in &self.frames {
            let returns = RETURNS.iter().position(|r| *r == frame.returns).unwrap_or(0);
            let prefixes = vm.list_value(&frame.prefixes);
            values.extend([frame.tail, frame.found.unwrap_or(Value::NIL), Value::from_bool(frame.found.is_some()),
                           frame.fallback.unwrap_or(Value::NIL), Value::from_bool(frame.fallback.is_some()), prefixes,
                           Value::from_bool(frame.inherit), count(returns), count(frame.steps), Value::from_bool(frame.t_ok)]);
        }
        values
    }
    /// The walk `values` gave, read again after the collector ran.
    pub(crate) fn from_values(vm: &mut Vm, values: &[Value]) -> Result<Self> {
        let (header, frames) = values.split_at(HEADER_VALUES);
        // A base is a character, never nil.
        let meta = (header[3] != Value::NIL).then_some(Meta { base: header[3], map: header[4] });
        let frames = frames.chunks_exact(FRAME_VALUES).map(|f| Ok(Frame {
            tail: f[0], found: (f[2] != Value::NIL).then_some(f[1]), fallback: (f[4] != Value::NIL).then_some(f[3]),
            prefixes: vm.list_values(f[5])?, inherit: f[6] != Value::NIL, returns: RETURNS[counted(f[7]).min(2)], steps: counted(f[8]),
            t_ok: f[9] != Value::NIL,
        })).collect::<Result<_>>()?;
        // A callback may have changed a heap string: its byte is found again.
        let byte = (header[8] != Value::NIL && Vm::image_value(header[0])).then(|| counted(header[8]));
        Ok(Self { keys: Keys::Lisp(header[0]), length: counted(header[1]), next: counted(header[2]), byte, meta,
                  event: header[5], defaults: header[6] != Value::NIL, frames, pending: PENDINGS[counted(header[7]).min(2)],
                  keymap: vm.known_symbol(Known::Keymap), limit: vm.list_limit() })
    }

    fn run(&mut self, vm: &mut Vm) -> Result<Walked> {
        loop {
            let (event, keymap, limit) = (self.event, self.keymap, self.limit);
            let frame = self.top();
            let stopped = match frame.scan(vm, event, keymap, limit)? {
                Scan::End => self.finish(vm)?,
                Scan::Binding(value) => self.unwrap(vm, explicit_binding(value), Pending::Binding)?,
                Scan::Enter { tail, returns } => {
                    let (inherit, t_ok) = (frame.inherit, frame.t_ok);
                    self.push(tail, inherit, t_ok, returns)?;
                    continue;
                }
            };
            if let Some(walked) = stopped { return Ok(walked); }
        }
    }
    /// Read the key's next event and look it up in MAP.
    fn begin_event(&mut self, vm: &mut Vm, map: Value) -> Result<()> {
        let decoded = match self.keys {
            Keys::Lisp(key) => vm.key_event_at(key, self.next, &mut self.byte)?,
            Keys::Inline(events) => vm.decode_key_event(events[self.next.min(1)], false)?,
        };
        self.next += 1;
        self.event = match decoded {
            Decoded::One(event) => event,
            Decoded::Meta(prefix, base) => {
                self.meta = Some(Meta { base, map });
                prefix
            }
            Decoded::Range(range) => vm.event_head(range),
        };
        self.push(vm.cons_pair(map)?.1, true, self.defaults, Return::Event)
    }
    fn push(&mut self, tail: Value, inherit: bool, t_ok: bool, returns: Return) -> Result<()> {
        if self.frames.len() > DEPTH { return Err("keymap nesting limit exceeded".into()); }
        self.frames.push(Frame { tail, found: None, prefixes: Vec::new(), fallback: None, t_ok, inherit, returns, steps: 0 });
        Ok(())
    }
    fn top(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a walk in progress has a frame")
    }
    /// Go on to the top frame's next entry, read from the live list.
    fn advance(&mut self, vm: &Vm) -> Step {
        let frame = self.top();
        frame.tail = vm.cons_pair(frame.tail)?.1;
        Ok(None)
    }
    /// `get_keyelt` of VALUE, which is for PENDING: stopped at a filter, or
    /// given where it belongs.
    fn unwrap(&mut self, vm: &mut Vm, value: Value, pending: Pending) -> Step {
        match vm.keymap_definition(value)? {
            Err((filter, object)) => {
                self.pending = pending;
                Ok(Some(Walked::Filter { filter, object }))
            }
            Ok(definition) if pending == Pending::Binding => self.bound(vm, definition),
            Ok(definition) => self.returned(vm, Some(definition)),
        }
    }
    /// The top frame found DEFINITION for the event.
    fn bound(&mut self, vm: &mut Vm, definition: Value) -> Step {
        let frame = self.top();
        if frame.found.is_none_or(|found| found == Value::NIL) { frame.found = Some(definition); }
        if vm.resolve_keymap(definition).is_some() {
            frame.prefixes.push(definition);
        } else if definition != Value::NIL {
            // A non-prefix shadows everything after it.
            return self.finish(vm);
        }
        self.advance(vm)
    }
    /// The top frame answers with its binding, composed prefixes or default.
    fn finish(&mut self, vm: &mut Vm) -> Step {
        let frame = self.top();
        let answer = match (frame.found, frame.fallback) {
            (None, Some(fallback)) => return self.unwrap(vm, fallback, Pending::Fallback),
            (None, None) => None,
            (found, _) => vm.keymap_prefixes(found, &frame.prefixes),
        };
        self.returned(vm, answer)
    }
    /// The top frame answered ANSWER: give it to the frame below.
    fn returned(&mut self, vm: &mut Vm, answer: Option<Value>) -> Step {
        let frame = self.frames.pop().expect("a frame answered");
        match frame.returns {
            Return::Event => self.event_bound(vm, answer.unwrap_or(Value::NIL)),
            Return::Embedded => match answer {
                Some(definition) => self.bound(vm, explicit_binding(definition)),
                None => self.advance(vm),
            },
            Return::Parent => {
                let Some(parent) = answer.and_then(|value| vm.resolve_keymap_as(value, self.keymap)) else {
                    return self.finish(vm);
                };
                // The prefixes found, then the parent's as their tail.
                let prefixes = &self.top().prefixes;
                let composed = prefixes.iter().rev().fold(parent, |tail, &prefix| vm.keymap_cons(prefix, tail));
                let composed = vm.keymap_cons(self.keymap, composed);
                self.returned(vm, Some(composed))
            }
        }
    }
    /// The frames' answer is BINDING: for a meta character's ESC, where its
    /// base is looked up next; else the event's binding, the walk's answer at
    /// the key's end, or the map for the next event.
    fn event_bound(&mut self, vm: &mut Vm, binding: Value) -> Step {
        let binding = match self.meta.take() {
            Some(meta) => match self.meta_map(vm, meta, binding)? {
                Some(binding) => binding,
                None => return Ok(None),
            },
            None => binding,
        };
        if self.next == self.length { return Ok(Some(Walked::Done(binding))); }
        let Some(prefix) = vm.resolve_keymap(binding) else {
            // Past a non-prefix: the count of the key's events read.
            return Ok(Some(Walked::Done(count(self.next))));
        };
        self.begin_event(vm, prefix)?;
        Ok(None)
    }
    /// `access_keymap_1`'s meta character, its ESC bound to `ESC_BINDING`: the
    /// base is looked up in the keymap ESC binds; else, with defaults, the
    /// meta character's map is searched for its `t` binding; else it is
    /// unbound.  None while frames look further.
    fn meta_map(&mut self, vm: &mut Vm, meta: Meta, esc_binding: Value) -> Result<Option<Value>> {
        let (event, map) = match vm.resolve_keymap(esc_binding) {
            Some(esc_map) => (meta.base, esc_map),
            None if self.defaults => (Value::TRUE, meta.map),
            None => return Ok(Some(Value::NIL)),
        };
        self.event = event;
        self.push(vm.cons_pair(map)?.1, true, self.defaults, Return::Event)?;
        Ok(None)
    }
}

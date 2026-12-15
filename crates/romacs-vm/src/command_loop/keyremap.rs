//! keyboard.c's translation scans (`keyremap`, `keyremap_step`) and the
//! order `read_key_sequence` runs them in: `input-decode-map` over every
//! sequence, the function key map over an undefined one, and
//! `key-translation-map` over any, each scanning only what the map before it
//! has finished with. Filters and translation functions can reenter Lisp.
use super::{Done, Known, M, call_bound, escape, signal};
use crate::brand::Gc;
use crate::gc::RootFrame;
use crate::keymap::{KeyWalk, Walked};
use crate::prim::{Kind, Leaf};
use crate::{Value, Vm};

pub(super) const INDEC: usize = 0;
pub(super) const FKEY: usize = 1;
pub(super) const KEYTRAN: usize = 2;

/// A keyboard.c `keyremap`: a scan through the translation map PARENT, at
/// MAP, the submap the events from START to END lead to.
#[derive(Clone, Copy)]
pub(super) struct Scan {
    parent: Value,
    pub(super) map: Value,
    pub(super) start: usize,
    pub(super) end: usize,
}

impl Scan {
    pub(super) fn new(map: Value) -> Self {
        Self { parent: map, map, start: 0, end: 0 }
    }
    /// The scan starts again at START, from its whole map.
    pub(super) fn reset(&mut self, start: usize) {
        self.map = self.parent;
        self.start = start;
        self.end = start;
    }
    /// The scan moves by DIFF events, after a translation before it.
    pub(super) fn shift(&mut self, diff: isize) {
        self.start = self.start.saturating_add_signed(diff);
        self.end = self.end.saturating_add_signed(diff);
    }
    pub(super) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        visit(&mut self.parent);
        visit(&mut self.map);
    }
}

/// `read_key_sequence` runs each scan up to the preceding scan's start.
/// A replacement ends the pass immediately, replaying the changed keys.
pub(super) fn translate<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize) -> Done<bool> {
    if scan(m, gc.by_ref(), depth, INDEC)? { return Ok(true); }
    let prefix = m.leaf(depth, |vm, depth| {
        let binding = vm.reads.sequence(depth).cursor.binding;
        Leaf::new(vm).keymapp(binding)
    });
    let bound = !prefix && !undefined(m, gc.by_ref(), depth)?;
    let skip = bound && m.leaf(depth, |vm, depth| vm.reads.sequence(depth).cursor.skip_function_keys());
    if !skip && scan(m, gc.by_ref(), depth, FKEY)? { return Ok(true); }
    scan(m, gc, depth, KEYTRAN)
}

fn scan<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize, which: usize) -> Done<bool> {
    while m.leaf(depth, move |vm, depth| vm.reads.sequence(depth).cursor.pending(which)) {
        let replace = which != FKEY || m.leaf(depth, |vm, depth| {
            let c = &vm.reads.sequence(depth).cursor;
            c.scans[FKEY].end + 1 == c.n
        }) && undefined(m, gc.by_ref(), depth)?;
        if remap_step(m, gc.by_ref(), depth, which, replace)? { return Ok(true); }
    }
    Ok(false)
}

/// Extend a scan by one event, then replace, descend or advance.
fn remap_step<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize, which: usize, replace: bool) -> Done<bool> {
    walk(m, gc.by_ref(), depth, Lookup::Translation(which))?;
    let function = m.leaf(depth, move |vm, depth| {
        vm.reads.sequence(depth).cursor.scans[which].end += 1;
        let next = vm.reads.act(depth).result;
        let next = translation(&Leaf::new(vm), next);
        vm.reads.act(depth).result = next;
        replace && crate::prim::prims::vars::function_p(&mut Leaf::new(vm), next).unwrap_or(false)
    });
    if function { call_translation(m, gc, depth, which)?; }
    m.leaf(depth, move |vm, depth| {
        let next = vm.reads.act(depth).result;
        let cx = Leaf::new(vm);
        let events = match cx.kind(next) {
            Kind::Vector if replace => Some(cx.vector_values(next).map_err(|fault| signal(vm, fault))?),
            Kind::String | Kind::Bytes if replace => Some(string_events(&cx, next)),
            _ => None,
        };
        if let Some(events) = events {
            vm.reads.sequence(depth).replace(which, events);
            return Ok(true);
        }
        let prefix = Leaf::new(vm).keymapp(next);
        let scan = &mut vm.reads.sequence(depth).cursor.scans[which];
        if prefix { scan.map = next; } else { scan.reset(scan.start + 1); }
        Ok(false)
    })
}

/// `access_keymap_keyremap`: use a symbol's function if it is an array or keymap.
fn translation(cx: &Leaf<'_>, value: Value) -> Value {
    if value == Value::NIL || cx.kind(value) != Kind::Symbol { return value; }
    let function = cx.symbol_function(value).unwrap_or(Value::NIL);
    if matches!(cx.kind(function), Kind::Vector | Kind::String | Kind::Bytes) || cx.keymapp(function) {
        function
    } else {
        value
    }
}

/// Bind the part being translated across the call, including any nested read.
fn call_translation<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize, which: usize) -> Done<()> {
    super::non_command_scope(m, gc.by_ref(), |m, gc| {
        call_bound(m, gc, depth, &["current-key-remap-sequence"], depth, move |vm, depth| {
            let f = vm.reads.sequence(depth);
            let scan = f.cursor.scans[which];
            let events = f.keybuf.get(scan.start..scan.end).unwrap_or_default().to_vec();
            Ok(vec![Leaf::new(vm).vector_from(events)])
        }, |vm, depth| Ok(vec![vm.reads.act(depth).result, Value::NIL]))
    })?;
    if m.leaf(depth, |vm, depth| {
        let next = vm.reads.act(depth).result;
        next == Value::NIL || matches!(Leaf::new(vm).kind(next), Kind::Vector | Kind::String | Kind::Bytes)
    }) { return Ok(()); }
    super::call(m, gc, depth, depth, |vm, depth| {
        let next = vm.reads.act(depth).result;
        let mut cx = Leaf::new(vm);
        Ok(vec![cx.intern("error"), cx.string("Function %s returns invalid key sequence"), next])
    })?;
    Err(())
}

/// keyboard.c `test_undefined`: nil, `undefined`, or a command remapped to it.
fn undefined<'b>(m: &mut M<'_, 'b>, gc: Gc<'_, 'b>, depth: usize) -> Done<bool> {
    let known = m.leaf(depth, |vm, depth| {
        let binding = vm.reads.sequence(depth).cursor.binding;
        if binding == Value::NIL || binding == vm.known_symbol(Known::Undefined) { return Some(true); }
        (Leaf::new(vm).kind(binding) != Kind::Symbol).then_some(false)
    });
    if let Some(known) = known { return Ok(known); }
    remap(m, gc, depth)?;
    Ok(m.leaf(depth, |vm, depth| {
        let undefined = vm.known_symbol(Known::Undefined);
        vm.reads.act(depth).result == undefined
    }))
}

/// The command stays rooted in the cursor across a filter. Only reuse the
/// point maps and their last answer while no Lisp has run since the lookup.
pub(super) fn remap<'b>(m: &mut M<'_, 'b>, gc: Gc<'_, 'b>, depth: usize) -> Done<()> {
    let miss = m.leaf(depth, |vm, depth| {
        let callouts = vm.reads.callouts;
        let f = vm.reads.sequence(depth);
        if let Some((command, value, at)) = f.remapped
            && command == f.cursor.binding && at == callouts && f.cursor.maps_at(at).is_some() {
            vm.reads.act(depth).result = value;
            return None;
        }
        Some(callouts)
    });
    let Some(callouts) = miss else { return Ok(()); };
    walk(m, gc, depth, Lookup::Remap)?;
    m.leaf((depth, callouts), |vm, (depth, callouts)| {
        let act = vm.reads.act(depth);
        if act.result.integer_value().is_some() { act.result = Value::NIL; }
        let remapping = act.result;
        if vm.reads.callouts == callouts {
            let f = vm.reads.sequence(depth);
            f.remapped = Some((f.cursor.binding, remapping, callouts));
        }
    });
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Lookup {
    Event,
    Translation(usize),
    Remap,
}

/// Run a map lookup to its answer, resuming each filter at its exact place.
/// The walk and its answer belong to the reading activation.
pub(super) fn walk<'b>(m: &mut M<'_, 'b>, mut gc: Gc<'_, 'b>, depth: usize, lookup: Lookup) -> Done<()> {
    let mut stop = m.leaf(depth, move |vm, depth| lookup.start(vm, depth))?;
    while let Some(filter) = stop {
        super::called(m, gc.by_ref(), depth, filter)?;
        stop = m.leaf(depth, |vm, depth| {
            let values = std::mem::take(&mut vm.reads.act(depth).walk);
            let walked = KeyWalk::from_values(vm, &values).and_then(|mut walk| {
                let result = vm.reads.act(depth).result;
                vm.key_walk_resume(&mut walk, result).map(|walked| (walk, walked))
            });
            walked_to(vm, depth, walked)
        })?;
    }
    Ok(())
}

impl Lookup {
    fn start(self, vm: &mut Vm, depth: usize) -> Done<Option<RootFrame>> {
        let walked = match self {
            Self::Event => {
                let f = vm.reads.sequence(depth);
                let (map, key) = (f.cursor.binding, f.key);
                event_walk(vm, map, key)
            }
            Self::Translation(which) => {
                let f = vm.reads.sequence(depth);
                let scan = f.cursor.scans[which];
                let key = f.keybuf.get(scan.end).copied().unwrap_or(Value::NIL);
                if Leaf::new(vm).keymapp(scan.parent) { event_walk(vm, scan.map, key) }
                else { vm.key_walk_events(Value::NIL, &[], true) }
            }
            Self::Remap => {
                let at = vm.reads.callouts;
                let c = &vm.reads.sequence(depth).cursor;
                let (command, maps) = (c.binding, c.maps_at(at));
                let maps = if let Some(maps) = maps { maps } else {
                    let maps = vm.current_active_maps(true, Value::NIL).map_err(|fault| signal(vm, fault))?;
                    vm.reads.sequence(depth).cursor.maps = Some((maps, at));
                    maps
                };
                let remap = vm.known_symbol(Known::Remap);
                vm.key_walk_events(maps, &[remap, command], false)
            }
        };
        walked_to(vm, depth, walked)
    }
}

/// Look up a parameterized event by its head unless it carries a position.
/// An unloaded autoload map binds nothing yet (VM2-AUTOLOAD1).
fn event_walk(vm: &mut Vm, map: Value, event: Value) -> crate::Result<(KeyWalk, Walked)> {
    let cx = Leaf::new(vm);
    let map = if map.tag_is(3) || cx.keymap(map).is_some() { map } else { Value::NIL };
    let key = match cx.pair(event) {
        Some((head, rest)) if cx.pair(rest).is_none_or(|(arg, _)| cx.pair(arg).is_none()) => head,
        _ => event,
    };
    vm.key_walk_events(map, &[key], true)
}

/// Where a walk stopped: done, its binding in the activation AT's result,
/// or at a filter, the walk kept in AT and the filter's call returned.
fn walked_to(vm: &mut Vm, at: usize, walked: crate::Result<(KeyWalk, Walked)>) -> Done<Option<RootFrame>> {
    match walked {
        Err(error) => {
            escape(vm, error);
            Err(())
        }
        Ok((_, Walked::Done(binding))) => {
            vm.reads.act(at).result = binding;
            Ok(None)
        }
        Ok((walk, Walked::Filter { filter, object })) => {
            let values = walk.values(vm);
            vm.reads.act(at).walk = values;
            let call = vm.known_symbol(Known::RomacsMenuFilter);
            Ok(Some(vm.root_frame(&[call, filter, object])))
        }
    }
}

/// A string translation's events, as `vconcat` gives them.
fn string_events(cx: &Leaf<'_>, string: Value) -> Vec<Value> {
    let mut events = Vec::new();
    let mut i = 0;
    while let Ok(Some(c)) = cx.string_char(string, i) {
        events.push(Value::integer(super::byte_char(i64::from(c))).unwrap_or(Value::NIL));
        i += 1;
    }
    events
}

const CHAR_SHIFT: i64 = 0x200_0000;
const CHAR_BITS: i64 = 0x3f_ffff;

/// An integer event C without its shift: its shift bit cleared, or an
/// upper-case character's lower case (DOWN) with its modifiers kept. None
/// when it has neither.
pub(super) fn unshifted_char(c: i64, down: impl FnOnce(i64) -> i64) -> Option<i64> {
    if c & CHAR_SHIFT != 0 { return Some(c & !CHAR_SHIFT); }
    let base = c & CHAR_BITS;
    let lower = down(base);
    (lower != base).then_some(lower | (c & !CHAR_BITS))
}

/// A symbol event's NAME without its `S-` modifier, GNU's modifiers being
/// spelled in the order A-C-H-M-S-s-: `C-S-f` is `C-f`. None without one.
pub(super) fn unshifted_name(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    let mut at = 0;
    while bytes.get(at + 1) == Some(&b'-') && matches!(bytes.get(at), Some(b'A' | b'C' | b'H' | b'M')) { at += 2; }
    (bytes.get(at) == Some(&b'S') && bytes.get(at + 1) == Some(&b'-')).then(|| format!("{}{}", &name[..at], &name[at + 2..]))
}

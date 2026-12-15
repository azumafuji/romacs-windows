//! A read's keys and the cursor through them. Only the cursor is copied
//! for prefix help. The three event buffers roll back to their saved lengths.
use super::keyremap::{FKEY, INDEC, KEYTRAN, Scan};
use crate::Value;

/// The part of a read a taken prefix-help key rewinds.
#[derive(Clone, Copy)]
pub(in crate::command_loop) struct Cursor {
    /// Events followed in the binding and events to replay before reading more.
    pub(in crate::command_loop) n: usize,
    pub(super) mock: usize,
    first_unbound: usize,
    pub(in crate::command_loop) scans: [Scan; 3],
    pub(in crate::command_loop) binding: Value,
    /// Maps taken at point and the Lisp call count at which they were current.
    pub(in crate::command_loop) maps: Option<(Value, u64)>,
    upper: Option<(usize, Value)>,
}

impl Cursor {
    fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        visit(&mut self.binding);
        if let Some((maps, _)) = &mut self.maps { visit(maps); }
        if let Some((_, event)) = &mut self.upper { visit(event); }
        for scan in &mut self.scans { scan.visit_values(visit); }
    }

    pub(in crate::command_loop) fn maps_at(&self, callouts: u64) -> Option<Value> {
        self.maps.filter(|&(_, at)| at == callouts).map(|(maps, _)| maps)
    }

    /// A complete binding with no decoding pending holds no function key.
    pub(in crate::command_loop) fn skip_function_keys(&mut self) -> bool {
        if self.scans[INDEC].start < self.n { return false; }
        if self.scans[FKEY].start < self.n { self.scans[FKEY].reset(self.n); }
        true
    }

    /// The preceding translation map must have finished with this event.
    pub(in crate::command_loop) fn pending(&self, which: usize) -> bool {
        let limit = if which == INDEC { self.n } else { self.scans[which - 1].start };
        self.scans[which].end < limit
    }
}

pub(super) struct Checkpoint {
    cursor: Cursor,
    fake_prefixed: usize,
    raw: usize,
    nonmenu: Value,
    pub(super) macro_events: Value,
    /// A nested read can replace the stream's keys entirely.
    pub(super) keys: Vec<Value>,
    pub(super) single_start: usize,
}

pub(super) struct Options {
    pub(super) command: bool,
    dont_downcase_last: bool,
    pub(super) can_return_switch_frame: bool,
}

/// One activation of keyboard.c's `read_key_sequence`.
pub(in crate::command_loop) struct KeyseqFrame {
    pub(in crate::command_loop) cursor: Cursor,
    pub(in crate::command_loop) keybuf: Vec<Value>,
    pub(super) raw: Vec<Value>,
    fake_prefixed: Vec<Value>,
    pub(super) keys_start: usize,
    /// The candidate for lookup. The original remains in keybuf on a click retry.
    pub(in crate::command_loop) key: Value,
    pub(super) delayed: Value,
    pub(super) checkpoint: Option<Box<Checkpoint>>,
    pub(in crate::command_loop) remapped: Option<(Value, Value, u64)>,
    pub(super) started: bool,
    pub(super) options: Options,
}

impl KeyseqFrame {
    pub(super) fn new((dont_downcase_last, command, can_return_switch_frame): (bool, bool, bool),
                      keys_start: usize, maps: [Value; 3]) -> Self {
        let cursor = Cursor {
            n: 0, mock: 0, first_unbound: usize::MAX, scans: maps.map(Scan::new),
            binding: Value::NIL, maps: None, upper: None,
        };
        Self {
            cursor, keybuf: Vec::new(), raw: Vec::new(), fake_prefixed: Vec::new(),
            keys_start, key: Value::NIL, delayed: Value::NIL, checkpoint: None, remapped: None,
            started: false, options: Options { command, dont_downcase_last, can_return_switch_frame },
        }
    }

    pub(in crate::command_loop) fn untouched(&self) -> bool {
        self.raw.is_empty() && !self.started && self.cursor.n == 0
    }

    pub(in crate::command_loop) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        self.cursor.visit_values(visit);
        self.keybuf.iter_mut().chain(&mut self.fake_prefixed).chain(&mut self.raw).for_each(&mut *visit);
        visit(&mut self.key);
        visit(&mut self.delayed);
        if let Some((command, remapping, _)) = &mut self.remapped { visit(command); visit(remapping); }
        if let Some(c) = &mut self.checkpoint {
            c.cursor.visit_values(visit);
            visit(&mut c.nonmenu);
            visit(&mut c.macro_events);
            c.keys.iter_mut().for_each(visit);
        }
    }

    pub(super) fn restart(&mut self) {
        self.cursor.n = 0;
        self.cursor.first_unbound = usize::MAX;
        self.checkpoint = None;
    }

    pub(super) fn reread(&mut self) -> Option<Value> {
        if self.cursor.n >= self.cursor.mock { return None; }
        self.key = self.keybuf[self.cursor.n];
        self.checkpoint = None;
        Some(self.key)
    }

    /// The first unbound prefix has run out of translations. Only its suffix
    /// should be replayed, with each scan starting at the same event as before.
    pub(super) fn drop_unbound(&mut self) -> bool {
        let c = &mut self.cursor;
        if c.first_unbound >= c.scans[KEYTRAN].start { return false; }
        let count = c.first_unbound + 1;
        self.keybuf.truncate(c.n);
        self.keybuf.drain(..count);
        c.mock = self.keybuf.len();
        for scan in &mut c.scans { scan.reset(scan.start.saturating_sub(count)); }
        true
    }

    pub(super) fn prefix_click(&mut self, area: Value) -> bool {
        if self.fake_prefixed.contains(&self.key) { return false; }
        self.keybuf.truncate(self.cursor.n);
        self.keybuf.extend([area, self.key]);
        self.cursor.mock = self.keybuf.len();
        self.fake_prefixed.push(self.key);
        true
    }

    /// Drop an unbound press or release, including its fake prefix. Replay
    /// when the prefix changed or the next event must take the first maps.
    pub(super) fn drop_click(&mut self) -> bool {
        let c = &mut self.cursor;
        let prefixed = c.n > 0 && self.fake_prefixed.contains(&self.keybuf[c.n]);
        let start = c.n - usize::from(prefixed);
        self.keybuf.truncate(start);
        c.mock = start;
        c.first_unbound = c.first_unbound.min(c.n);
        for scan in &mut c.scans {
            if scan.end > start { scan.reset(scan.start.min(start)); }
        }
        prefixed || start == 0
    }

    /// Only a bound simplification replaces the original event.
    pub(super) fn follow(&mut self, binding: Value) -> Value {
        let c = &mut self.cursor;
        c.binding = binding;
        if binding == Value::NIL {
            self.key = self.keybuf[c.n];
            c.first_unbound = c.first_unbound.min(c.n);
        } else {
            self.keybuf[c.n] = self.key;
            c.first_unbound = c.first_unbound.max(c.n + 1);
        }
        c.n += 1;
        self.key
    }

    /// A translation owns its replacement and shifts every earlier scan by
    /// the change in length. Later scans have not reached these events yet.
    pub(in crate::command_loop) fn replace(&mut self, which: usize, events: Vec<Value>) {
        let c = &mut self.cursor;
        let scan = c.scans[which];
        let before = self.keybuf.len();
        let after = scan.start + events.len();
        self.keybuf.splice(scan.start.min(before)..scan.end.min(before), events);
        c.scans[which].reset(after);
        c.mock = self.keybuf.len();
        let diff = isize::try_from(c.mock).unwrap_or(0) - isize::try_from(before).unwrap_or(0);
        for earlier in &mut c.scans[..which] { earlier.shift(diff); }
    }

    pub(super) fn shift_down(&mut self, lower: Value) {
        let c = &mut self.cursor;
        self.keybuf[c.n - 1] = lower;
        c.upper = Some((c.n - 1, self.key));
        c.mock = c.n.max(c.mock);
        // A shifted function key goes through the function map again
        // (S-backspace reaches DEL through backspace).
        if self.key.integer_value().is_none() {
            c.scans[FKEY].reset(0);
            c.scans[KEYTRAN].reset(0);
        }
    }

    /// Whether a shift translation survives in the finished sequence.
    pub(super) fn finish_shift(&mut self) -> bool {
        let c = &self.cursor;
        let Some((at, event)) = c.upper else { return false; };
        if at + 1 == c.n && (self.options.dont_downcase_last || c.binding == Value::NIL) {
            self.keybuf[at] = event;
            return false;
        }
        true
    }

    pub(super) fn checkpoint(&mut self, nonmenu: Value, macro_events: Value, keys: Vec<Value>, single_start: usize) {
        self.checkpoint = Some(Box::new(Checkpoint {
            cursor: self.cursor, fake_prefixed: self.fake_prefixed.len(), raw: self.raw.len(),
            nonmenu, macro_events, keys, single_start,
        }));
    }

    pub(super) fn can_restore(&self) -> bool {
        let c = &self.cursor;
        self.checkpoint.as_ref().is_some_and(|saved| saved.cursor.n + 1 == c.n)
            && c.mock <= c.n && c.scans.iter().all(|scan| scan.start >= c.n)
    }

    /// Keep the saved stream keys rooted until the nonmenu watcher returns.
    pub(super) fn restore(&mut self) -> Option<Value> {
        let saved = self.checkpoint.as_ref()?;
        self.cursor = saved.cursor;
        self.keybuf.truncate(self.cursor.n);
        self.fake_prefixed.truncate(saved.fake_prefixed);
        self.raw.truncate(saved.raw);
        Some(saved.nonmenu)
    }
}

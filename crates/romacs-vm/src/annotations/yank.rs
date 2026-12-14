//! Kill ring and property runs consumed by the Lisp yank handlers.
use super::{Place, defaults::YANK_EXCLUDED};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::data::{self, LispString, Object};
use crate::properties::Key;
use crate::store_val::{StoreVal, store_key};
use crate::{Primitive, Result, Value, Vm};

fn offset(v: Value) -> Result<CharOffset> {
    CharOffset::from_position(v.as_integer()?).ok_or_else(|| "index out of range".into())
}

impl Vm {
    fn annotation_set_variable(&mut self, name: &str, value: Value) {
        let slot = self.slot(name);
        self.set_var(slot, value);
    }
    /// insert-for-yank-1's `(setq this-command COMMAND)`: an input-stream
    /// cell, so through the variable's forward, not its symbol slot.
    fn annotation_set_command(&mut self, command: Value) -> Result<()> {
        let slot = self.slot("this-command");
        self.assign_variable(slot, command)
    }

    pub(super) fn kill_new(&mut self, start: usize, n: usize) -> Result<Value> {
        if !(1..=2).contains(&n) {
            return Err("wrong primitive arity".into());
        }
        let string = self.mutator.stack[start];
        self.str_view(string).ok_or("string required")?;
        let old = self.annotation_variable("kill-ring");
        let values = self.list_values(old)?;
        let ring = if n == 2 && self.mutator.stack[start + 1] != Value::NIL && old != Value::NIL {
            let at = self.writable_cons(old)?;
            self.conses.set_car(at, string);
            old
        } else {
            let max =
                usize::try_from(self.annotation_variable("kill-ring-max").as_integer()?)
                    .map_err(|_| "positive kill-ring-max required")?;
            if max == 0 {
                return Err("positive kill-ring-max required".into());
            }
            let ring = self.alloc_cons(string, old);
            if values.len() >= max {
                let mut tail = ring;
                for _ in 1..max {
                    tail = self.cons_pair(tail)?.1;
                }
                let at = self.writable_cons(tail)?;
                self.conses.set_cdr(at, Value::NIL);
            }
            ring
        };
        self.annotation_set_variable("kill-ring", ring);
        self.annotation_set_variable("kill-ring-yank-pointer", ring);
        Ok(Value::NIL)
    }

    pub(super) fn current_kill(&mut self, start: usize, n: usize) -> Result<Value> {
        if !(1..=2).contains(&n) {
            return Err("wrong primitive arity".into());
        }
        let ring = self.annotation_variable("kill-ring");
        let values = self.list_values(ring)?;
        if values.is_empty() {
            return Err("kill ring is empty".into());
        }
        let mut tail = ring;
        let pointer = self.annotation_variable("kill-ring-yank-pointer");
        let count = i64::try_from(values.len()).map_err(|_| "kill ring too large")?;
        let mut offset = 0;
        for i in 0..count {
            if tail == pointer {
                offset = i;
                break;
            }
            tail = self.cons_pair(tail)?.1;
        }
        let step = self.mutator.stack[start].as_integer()?;
        let at = usize::try_from((offset + step).rem_euclid(count)).map_err(|_| "invalid kill ring index")?;
        if n == 1 || self.mutator.stack[start + 1] == Value::NIL {
            let mut tail = ring;
            for _ in 0..at {
                tail = self.cons_pair(tail)?.1;
            }
            self.annotation_set_variable("kill-ring-yank-pointer", tail);
        }
        Ok(values[at])
    }

    /// The first segment whose resolved handler is HANDLER, or None when
    /// the entire string uses it. Property runs already have byte offsets.
    fn yank_segment(&self, source: Value, key: Value, handler: Value) -> Result<Option<LispString>> {
        let Some(Object::String(text) | Object::RawString(text)) = self.object_if(source) else {
            return Ok(None);
        };
        let runs = text.properties.runs();
        let limit = text.bytes().len();
        let mut at = 0;
        while at < limit {
            at = runs.next_change(at, limit);
            if at == limit { break; }
            let place = Place::store(runs.at(at).map(|(set, _)| set), &self.store_pool);
            if self.annotation_resolve(&place, key)? != handler {
                let mut part = LispString::from_bytes(text.bytes()[..at].to_vec(), text.is_multibyte());
                part.properties = text.properties.slice(0..at);
                return Ok(Some(part));
            }
        }
        Ok(None)
    }

    pub(super) fn yank_part(&mut self, start: usize, n: usize) -> Result<Value> {
        if n != 1 { return Err("wrong primitive arity".into()); }
        let source = self.mutator.stack[start];
        self.str_view(source).ok_or("string required")?;
        let key = Value::reference(self.slot("yank-handler") + 1, 7);
        let handler = self.annotation_resolve(&self.annotation_place(source, 0)?, key)?;
        let part = self.yank_segment(source, key, handler)?;
        let fields = self.list_values(handler)?;
        let function = fields.first().copied().unwrap_or(Value::NIL);
        let (string, next) = if let Some(part) = part {
            let count = part.len();
            (self.allocate_object(data::string_object(part)), Value::integer(count)?)
        } else {
            (source, Value::NIL)
        };
        let param = fields.get(1).copied().filter(|v| *v != Value::NIL).unwrap_or(string);
        Ok(self.allocate_object(Object::Vector(vec![handler, param, function, next])))
    }

    pub(super) fn yank_property_run(&mut self, start: usize, n: usize) -> Result<Value> {
        if n != 3 {
            return Err("wrong primitive arity".into());
        }
        let index = self.buffer_index()?;
        let object = self.buffer_cell();
        let a = usize::try_from(self.mutator.stack[start].as_integer()?)
            .map_err(|_| "index out of range")?;
        let end = usize::try_from(self.mutator.stack[start + 1].as_integer()?)
            .map_err(|_| "index out of range")?;
        let key = self.mutator.stack[start + 2];
        let value = self.annotation_resolve(&self.annotation_place(object, a)?, key)?;
        let Object::Buffer(text) = &self.objects[index] else {
            return Err("text buffer required".into());
        };
        let mut at = text.byte_of_char(CharOffset(a.checked_sub(1).ok_or("index out of range")?))?;
        let limit = text.byte_of_char(CharOffset(end.checked_sub(1).ok_or("index out of range")?))?;
        if at > limit || limit > text.accessible().end {
            return Err("index out of range".into());
        }
        while at < limit {
            at = ByteOffset(text.store().props().next_change(at.0, limit.0));
            if at == limit { break; }
            let place = Self::annotation_place_at_byte(text, &self.store_pool, at)?;
            if self.annotation_resolve(&place, key)? != value { break; }
        }
        let end = Value::integer(text.char_of_byte(at)?.position())?;
        Ok(self.allocate_object(Object::Vector(vec![value, end])))
    }

    pub(super) fn yank_properties(&mut self, op: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive::{YankCategory, YankFontLockFace};
        if n != 3 {
            return Err("wrong primitive arity".into());
        }
        let value = self.mutator.stack[start];
        if value == Value::NIL
            || op == YankFontLockFace
                && self.annotation_variable("font-lock-defaults") != Value::NIL
        {
            return Ok(Value::NIL);
        }
        let category = if op == YankCategory {
            let plist = self.list_values(self.annotation_symbol_plist(value)?)?;
            if !plist.len().is_multiple_of(2) {
                return Err("property list required".into());
            }
            plist
                .chunks_exact(2)
                .map(|pair| Ok((Key::of(pair[0]).ok_or("symbol required")?, pair[1])))
                .collect::<Result<Vec<_>>>()?
        } else {
            vec![]
        };
        let category_uninterned = category.iter().any(|&(k, _)| self.is_uninterned_key(k));
        let category_sv: Vec<(Key, StoreVal)> = category
            .into_iter()
            .map(|(k, v)| (k, self.intern_store_val(v)))
            .collect();
        let face_sv = (op == YankFontLockFace).then(|| self.intern_store_val(value));
        let index = self.buffer_index()?;
        let Object::Buffer(t) = self.objects.entry_mut(index) else {
            return Err("text buffer required".into());
        };
        let a = t.byte_of_char(offset(self.mutator.stack[start + 1])?)?;
        let b = t.byte_of_char(offset(self.mutator.stack[start + 2])?)?;
        let range = a.min(b)..a.max(b);
        if range.start < t.accessible().start || range.end > t.accessible().end {
            return Err("index out of range".into());
        }
        let changed = if let Some(face) = face_sv {
            t.prop_put(range.start.0..range.end.0, &[(store_key(Key::FACE), face, romacs_store::Typed::None)], false)
        } else {
            t.prop_merge_defaults(range.start.0..range.end.0, &category_sv, category_uninterned)
        };
        if changed { t.state.record_change(false); }
        Ok(Value::NIL)
    }

    /// None means that all properties are excluded.
    fn yank_exclusions(&self) -> Result<Option<Vec<Key>>> {
        let Some(slot) = self.names.get("yank-excluded-properties") else {
            return Ok(Some(YANK_EXCLUDED.iter().filter_map(|name| self.property_key(name)).collect()));
        };
        let value = self.var(*slot);
        if value == Value::TRUE { return Ok(None); }
        let keys = self.list_values(value)?.into_iter()
            .map(|symbol| Key::of(symbol).ok_or_else(|| "symbol required".to_owned()))
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(keys))
    }

    pub(super) fn yank_finalize(&mut self, start: usize, n: usize) -> Result<Value> {
        if n != 4 {
            return Err("wrong primitive arity".into());
        }
        let fields = self.list_values(self.mutator.stack[start + 2])?;
        let noexclude = self.mutator.stack[start + 3] == Value::NIL;
        let excluded = if noexclude { Some(vec![]) } else { self.yank_exclusions()? };
        let true_sv = self.intern_store_val(Value::TRUE);
        let index = self.buffer_index()?;
        let Object::Buffer(t) = self.objects.entry_mut(index) else {
            return Err("text buffer required".into());
        };
        let a = t.byte_of_char(offset(self.mutator.stack[start])?)?;
        let b = t.byte_of_char(offset(self.mutator.stack[start + 1])?)?;
        let range = a.min(b)..a.max(b);
        if !noexclude {
            let changed = match excluded {
                Some(keys) => {
                    let sk: Vec<_> = keys.into_iter().map(store_key).collect();
                    t.prop_remove(range.start.0..range.end.0, &sk)
                }
                None => t.prop_set(range.start.0..range.end.0, romacs_store::PropSet::default(), false),
            };
            if changed {
                t.state.record_change(false);
            }
        }
        if b > a {
            let last = t.byte_of_char(CharOffset(t.char_of_byte(b)?.0 - 1))?;
            if t.store().props_ref_at(last.0).is_some_and(|(s, _)| !s.is_empty())
                && t.prop_put(last.0..b.0, &[(store_key(Key::REAR_NONSTICKY), true_sv, romacs_store::Typed::None)], false)
            {
                t.state.record_change(false);
            }
        }
        if self.annotation_variable("yank-undo-function") == Value::TRUE {
            self.annotation_set_variable(
                "yank-undo-function",
                fields.get(3).copied().unwrap_or(Value::NIL),
            );
        }
        if let Some(command) = fields.get(4).filter(|v| **v != Value::NIL) {
            self.annotation_set_command(*command)?;
        }
        Ok(Value::NIL)
    }
}

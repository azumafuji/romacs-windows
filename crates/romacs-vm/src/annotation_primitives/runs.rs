//! Indexed property searches and walks over the runs that decide a value.
use crate::{
    Value, Vm,
    coordinates::{ByteOffset, CharOffset, text_count},
    data::Object,
};

/// What a walk of the runs that decide a property found.
pub(super) enum RunWalk<T> {
    /// The object's properties are not kept by key, or the property is no
    /// symbol: read by position.
    ByPosition,
    /// What the walk's function answered, or None when no run made it
    /// answer.
    Walked(Option<T>),
}

impl Vm {
    /// textprop.c `Ftext_property_not_all`: the first position in START..END
    /// whose PROPERTY (as `get-text-property` reads it) is not eq to VALUE.
    /// A property is constant within an interval, so a per-position scan
    /// returns GNU's interval start.
    pub(crate) fn text_property_not_all_values(
        &mut self,
        start: Value,
        end: Value,
        property: Value,
        value: Value,
        object: Value,
    ) -> crate::prim::Out {
        self.text_property_scan(start, end, property, value, object, false)
    }

    /// textprop.c `Ftext_property_any`.
    pub(crate) fn text_property_any_values(
        &mut self,
        start: Value,
        end: Value,
        property: Value,
        value: Value,
        object: Value,
    ) -> crate::prim::Out {
        self.text_property_scan(start, end, property, value, object, true)
    }

    /// The first position from START to END whose PROPERTY is (EQUAL) or is
    /// not (otherwise) `eq` to VALUE.
    fn text_property_scan(
        &mut self,
        start: Value,
        end: Value,
        property: Value,
        value: Value,
        object: Value,
        equal: bool,
    ) -> crate::prim::Out {
        use crate::prim::Fault;
        let object = self.property_query_object(object)?;
        // CHECK_STRING_OR_BUFFER comes first in validate_interval_range.
        if self.str_view(object).is_none() && !matches!(self.object_if(object), Some(Object::Buffer(_) | Object::ByteBuffer(_))) {
            return Err(Fault::Wrong("buffer-or-string-p", object));
        }
        let (mut from, mut to) = (self.text_property_position(start)?, self.text_property_position(end)?);
        // validate_interval_range answers an empty range before checking it.
        if from == to { return Ok(Value::NIL); }
        if from > to { std::mem::swap(&mut from, &mut to); }
        // validate_interval_range: BEGV..ZV of a buffer, 0..length of a string.
        let (low, high) = if let Some(string) = self.str_view(object) { (0, text_count(string.len())) } else {
            let text = self.object_if(object).and_then(|o| crate::text_access::TextRef::of(o).ok());
            let text = text.ok_or_else(|| Fault::Wrong("buffer-or-string-p", object))?;
            text.bounds().map_err(Fault::Error)?
        };
        if from < low || to > high { return Err(Fault::Range(start, end)); }
        // No text or no property intervals: GNU consults no plist at all,
        // not even default-text-properties.
        let intervals = self.object_prop_runs(object).is_some_and(|r| !r.props_is_empty());
        // Every position's PROPERTY is then nil.
        if low == high || !intervals {
            return Ok(if (value == Value::NIL) == equal { Value::integer(from).map_err(Fault::Error)? } else { Value::NIL });
        }
        if let Some(bytes) = self.property_run_bytes(object, from, to)
            && let RunWalk::Walked(hit) = self.find_property_run(object, property, bytes, value, equal)?
        {
            let Some(byte) = hit else { return Ok(Value::NIL) };
            return Value::integer(self.property_query_scalar(object, byte)?).map_err(Fault::Error);
        }
        for at in from..to {
            if (self.property_textget(object, at, property)? == value) == equal {
                return Value::integer(at).map_err(Fault::Error);
            }
        }
        Ok(Value::NIL)
    }

    /// The first matching run, using the store's key index when no
    /// aliases, category or default can affect the answer.
    fn find_property_run(
        &self, object: Value, property: Value, bytes: std::ops::Range<ByteOffset>, value: Value, equal: bool,
    ) -> std::result::Result<RunWalk<ByteOffset>, crate::prim::Fault> {
        use romacs_store::Dir::Forward;
        let Some(runs) = self.object_prop_runs(object) else { return Ok(RunWalk::ByPosition) };
        if let Some(key) = self.direct_prop_key(runs, property)? {
            let hit = runs.prop_unlike_by(Forward, bytes.start.0..bytes.end.0, key, |p| {
                (p.map_or(Value::NIL, |x| self.store_pool.resolve(&x.value)) == value) != equal
            });
            return Ok(RunWalk::Walked(hit.map(ByteOffset)));
        }
        self.property_value_runs(Forward, runs, property, bytes, |run, here| {
            ((here == value) == equal).then_some(run.start)
        })
    }

    /// Byte range of a validated property query on a string or buffer.
    pub(super) fn property_run_bytes(&self, object: Value, from: i64, to: i64) -> Option<std::ops::Range<ByteOffset>> {
        let byte = |at: i64| match self.object_if(object)? {
            Object::String(s) | Object::RawString(s) => s.byte_offset(CharOffset(usize::try_from(at).ok()?)).map(ByteOffset),
            Object::Buffer(b) => b.byte_of_char(CharOffset::from_position(at)?).ok(),
            Object::ByteBuffer(_) => Some(ByteOffset(CharOffset::from_position(at)?.0)),
            _ => None,
        };
        Some(byte(from)?..byte(to)?)
    }

    /// When PROP's textget in RUNS depends only on PROP itself (no `category`
    /// in RUNS, no active alias of PROP in RUNS, and no non-nil default),
    /// return its store key for O(1)/O(log n) monoid queries.
    fn direct_prop_key(
        &self,
        runs: &romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>,
        prop: Value,
    ) -> std::result::Result<Option<romacs_store::props::Key>, crate::prim::Fault> {
        use crate::prim::Fault;
        let Some(name) = crate::properties::Key::of(prop) else {
            return Ok(None);
        };
        if runs.has_prop_key(crate::store_val::store_key(crate::properties::Key::CATEGORY)) {
            return Ok(None);
        }
        let (alist, defaults) = self.textget_variables();
        if defaults != Value::NIL
            && self.annotation_plist(defaults, prop).map_err(Fault::Error)?.is_some_and(|v| v != Value::NIL)
        {
            return Ok(None);
        }
        if alist != Value::NIL {
            let mut tail = self.annotation_alias_tail(alist, prop).map_err(Fault::Error)?;
            for _ in 0..self.annotation_list_length(tail).map_err(Fault::Error)? {
                let (alias, rest) = self.cons_pair(tail).map_err(Fault::Error)?;
                if crate::properties::Key::of(alias)
                    .is_none_or(|k| runs.has_prop_key(crate::store_val::store_key(k)))
                {
                    return Ok(None);
                }
                tail = rest;
            }
        }
        Ok(Some(crate::store_val::store_key(name)))
    }

    /// One directional single-property change query over any buffer or string's RUNS.
    pub(super) fn single_property_change_in_runs(
        &self,
        dir: romacs_store::Dir,
        runs: &romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>,
        bytes: std::ops::Range<ByteOffset>,
        prop: Value,
    ) -> std::result::Result<RunWalk<ByteOffset>, crate::prim::Fault> {
        if let Some(sk) = self.direct_prop_key(runs, prop)? {
            let pool = &self.store_pool;
            let (at, limit) = match dir {
                romacs_store::Dir::Forward => (bytes.start.0, bytes.end.0),
                romacs_store::Dir::Backward => (bytes.end.0, bytes.start.0),
            };
            let (hit, _) = runs.single_prop_change_by_counted(dir, at, limit, sk, |a, b| {
                let v = |p: Option<&romacs_store::props::Prop<crate::store_val::StoreVal>>| p.map_or(Value::NIL, |x| pool.resolve(&x.value));
                v(a) == v(b)
            });
            return Ok(RunWalk::Walked((hit != limit).then_some(ByteOffset(hit))));
        }
        let mut here = None;
        self.property_value_runs(dir, runs, prop, bytes, |run, value| {
            let edge = match dir {
                romacs_store::Dir::Forward => run.start,
                romacs_store::Dir::Backward => run.end,
            };
            (*here.get_or_insert(value) != value).then_some(edge)
        })
    }

    fn resolve_run_value(
        &self,
        values: &[(crate::properties::Key, Value)],
        prop: Value,
        unset: &mut Option<Value>,
    ) -> std::result::Result<Value, crate::prim::Fault> {
        if let (true, Some(value)) = (values.is_empty(), *unset) {
            return Ok(value);
        }
        let value = self.annotation_resolve(values, prop).map_err(crate::prim::Fault::Error)?;
        if values.is_empty() {
            *unset = Some(value);
        }
        Ok(value)
    }

    fn step_key_run(
        &self,
        runs: &romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>,
        dir: romacs_store::Dir,
        at: usize,
        limit: usize,
        active: &[(crate::properties::Key, romacs_store::Key)],
    ) -> (std::ops::Range<usize>, Vec<(crate::properties::Key, Value)>) {
        if active.is_empty() {
            return match dir {
                romacs_store::Dir::Forward => (at..limit, Vec::new()),
                romacs_store::Dir::Backward => (limit..at, Vec::new()),
            };
        }
        let sample = match dir {
            romacs_store::Dir::Forward => at,
            romacs_store::Dir::Backward => at - 1,
        };
        let values = runs.at(sample).map_or_else(Vec::new, |(set, _)| {
            active.iter().filter_map(|&(k, sk)| set.get(sk).map(|p| (k, self.store_pool.resolve(&p.value)))).collect()
        });
        let next = active.iter().fold(limit, |lim, &(_, sk)| match dir {
            romacs_store::Dir::Forward => lim.min(runs.single_prop_change(dir, at, lim, sk).0),
            romacs_store::Dir::Backward => lim.max(runs.single_prop_change(dir, at, lim, sk).0),
        });
        match dir {
            romacs_store::Dir::Forward => (at..next, values),
            romacs_store::Dir::Backward => (next..at, values),
        }
    }

    /// RUNS in BYTES as stretches over which textget of PROP is one value,
    /// in DIR (`Forward` or `Backward`), until F answers one.
    fn property_value_runs<T>(
        &self,
        dir: romacs_store::Dir,
        runs: &romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>,
        prop: Value,
        bytes: std::ops::Range<ByteOffset>,
        mut f: impl FnMut(std::ops::Range<ByteOffset>, Value) -> Option<T>,
    ) -> std::result::Result<RunWalk<T>, crate::prim::Fault> {
        let Some(name) = crate::properties::Key::of(prop) else { return Ok(RunWalk::ByPosition) };
        let mut keys = vec![name, crate::properties::Key::CATEGORY];
        let mut looked_up = false;
        let (mut cur, limit) = match dir {
            romacs_store::Dir::Forward => (bytes.start.0, bytes.end.0),
            romacs_store::Dir::Backward => (bytes.end.0, bytes.start.0),
        };
        let mut unset = None;
        'walk: loop {
            let active: Vec<_> = keys.iter().filter_map(|&k| {
                let sk = crate::store_val::store_key(k);
                runs.has_prop_key(sk).then_some((k, sk))
            }).collect();
            while match dir { romacs_store::Dir::Forward => cur < limit, romacs_store::Dir::Backward => cur > limit } {
                let (span, values) = self.step_key_run(runs, dir, cur, limit, &active);
                if !looked_up && !values.iter().any(|(k, _)| *k == name) {
                    looked_up = true;
                    let Ok(aliases) = self.annotation_alias_keys(prop) else { return Ok(RunWalk::ByPosition) };
                    if !aliases.is_empty() {
                        keys.extend(aliases);
                        continue 'walk;
                    }
                }
                let here = self.resolve_run_value(&values, prop, &mut unset)?;
                if let Some(answer) = f(ByteOffset(span.start)..ByteOffset(span.end), here) {
                    return Ok(RunWalk::Walked(Some(answer)));
                }
                cur = match dir { romacs_store::Dir::Forward => span.end, romacs_store::Dir::Backward => span.start };
            }
            return Ok(RunWalk::Walked(None));
        }
    }
}

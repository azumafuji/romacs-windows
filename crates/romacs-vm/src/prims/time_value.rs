//! Native timestamps as Lisp values. File metadata, first-change undo
//! records and clock reads must agree on both the format and the precision.
use super::{Fault, Leaf, Out, Value, Vm};
use crate::{forwarded::VisitedModtime, numbers::bignum_ops::IntResult};

/// Nanoseconds since the epoch on the host clock, negative before it: every
/// nanosecond kept, the magnitude of a reading before the epoch included.
pub(crate) fn now_nanos() -> i128 {
    match crate::host::clock().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos().cast_signed(),
        Err(error) => -error.duration().as_nanos().cast_signed(),
    }
}

pub(super) fn invalid_time() -> Fault { Fault::Error("Invalid time specification".into()) }
pub(super) fn time_overflow() -> Fault { Fault::Error("Specified time is not representable".into()) }
pub(super) fn time_integer(cx: &Leaf<'_>, v: Value) -> std::result::Result<i128, Fault> {
    if let Some(n) = v.integer_value() { return Ok(i128::from(n)); }
    cx.bignum_ref(v).ok_or_else(invalid_time)?.try_to_i128().ok_or_else(time_overflow)
}

/// The optional microseconds and picoseconds after HIGH and LOW.
/// A dotted tail supplies the microseconds directly.
pub(super) fn subsecond_fields(cx: &Leaf<'_>, tail: Value) -> (Value, Value, i64) {
    let zero = Value::expect_fixnum(0);
    if let Some((us, rest)) = cx.pair(tail) {
        if let Some((ps, _)) = cx.pair(rest) { (us, ps, 1_000_000_000_000) }
        else { (us, zero, 1_000_000) }
    } else if tail == Value::NIL { (zero, zero, 1) }
    else { (tail, zero, 1_000_000) }
}

pub(in crate::prim) fn nanos(seconds: i64, subsecond: i64) -> i128 {
    i128::from(seconds) * 1_000_000_000 + i128::from(subsecond)
}

/// GNU `make_lisp_time`. Floor before splitting so negative times keep
/// nonnegative microsecond and picosecond fields.
pub(super) fn list_fields(nanos: i128) -> [i128; 4] {
    let seconds = nanos.div_euclid(1_000_000_000);
    let ns = nanos.rem_euclid(1_000_000_000);
    [seconds.div_euclid(65536), seconds.rem_euclid(65536), ns / 1000, ns % 1000 * 1000]
}

impl Leaf<'_> {
    pub(in crate::prim) fn list_time_output(&mut self) -> Result<bool, Fault> {
        Ok(self.variable_or_nil("current-time-list")? != Value::NIL)
    }

    pub(in crate::prim) fn time_list(&mut self, nanos: i128) -> Value {
        let fields = list_fields(nanos).map(|n| self.int_result(IntResult::from_i128(n)));
        self.list(&fields)
    }

    pub(in crate::prim) fn time_pair(&mut self, ticks: i128, hz: i64) -> Value {
        let ticks = self.int_result(IntResult::from_i128(ticks));
        self.cons(ticks, Value::expect_fixnum(hz))
    }

    pub(in crate::prim) fn lisp_time(&mut self, nanos: i128) -> Out {
        Ok(if self.list_time_output()? {
            self.time_list(nanos)
        } else {
            self.time_pair(nanos, 1_000_000_000)
        })
    }

    pub(in crate::prim) fn visited_time(&mut self, state: VisitedModtime) -> Out {
        match state {
            VisitedModtime::Unknown => Ok(Value::expect_fixnum(0)),
            VisitedModtime::Missing => Ok(Value::expect_fixnum(-1)),
            VisitedModtime::Known { seconds, nanos: ns, .. } => self.lisp_time(nanos(seconds, ns)),
        }
    }
}

impl Vm {
    /// The timestamp for `buffer-display-time` in the current Lisp format.
    pub(crate) fn lisp_time_now(&mut self) -> crate::Result<Value> {
        Leaf::new(self).lisp_time(now_nanos()).map_err(crate::forwarded::fault_text)
    }

    /// The same timestamp `visited-file-modtime` would report, for undo.
    pub(crate) fn visited_modtime_value(&mut self, buffer: usize) -> crate::Result<Value> {
        let state = self.objects.per_buffer(buffer).ok_or("buffer required")?.modtime;
        Leaf::new(self).visited_time(state).map_err(crate::forwarded::fault_text)
    }
}

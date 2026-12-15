//! GNU list-walking and signal-data semantics for the core primitives.
//!
//! The legacy primitives return text errors and `conditions.rs` maps those to a
//! condition on the cold path by re-deriving GNU's data from the arguments
//! still on the stack. Nothing here retains a `Value` past the call: every
//! function reads the argument registers and returns.
//!
//! These primitives stay on the legacy enum ONLY because the threaded engine
//! keys its compiled fast paths on `Primitive::{Car, Cdr, Cons, Eq, Null, Memq,
//! Nth, Length}` (threaded.rs `Op::Direct`) and the generated `defsubr!` path is
//! uncached (PRIMITIVE-DOCTRINE U4, unmeasured). `nreverse` stays because the
//! image contract needs GNU's read-only error behind a raw VM error and a
//! generated `Fault` can only become a Lisp condition. `substring` has neither
//! constraint and lives in `prims/fns_core.rs`.
use super::{Primitive, Result, Value, Vm, data, prim::Fault};

/// GNU's `FOR_EACH_TAIL_THRESHOLD` for walks that can quit.
pub(crate) fn tail_poll_due(steps: i64) -> bool {
    steps.cast_unsigned().is_multiple_of(4096)
}

/// GNU's `FOR_EACH_TAIL_STEP_CYCLEP` with the counter and tortoise
/// saved by Lisp continuations. Compare before counting. Lisp observes
/// both the detecting tail and the number of steps before a cycle.
/// A cycle ends a safe walk and signals the detecting tail in a strict one.
pub(crate) fn next_tail(tail: Value, tortoise: Value, steps: i64) -> Option<(Value, Value, i64)> {
    if tail == tortoise { return None; }
    let steps = steps + 1;
    let teleport = tail_poll_due(steps) && steps.cast_unsigned().is_power_of_two();
    Some((tail, if teleport { tail } else { tortoise }, steps))
}

/// Cycle detection for a native loop. A Lisp callback must save the
/// tortoise and step count in traced registers and resume with `next_tail`.
pub(crate) struct TailWalk {
    tortoise: Value,
    steps: i64,
}

impl TailWalk {
    pub(crate) fn new(head: Value) -> Self {
        Self { tortoise: head, steps: 0 }
    }

    /// Check the tail reached by one step of the caller's walk.
    pub(crate) fn cycle(&mut self, tail: Value) -> bool {
        let Some((_, tortoise, steps)) = next_tail(tail, self.tortoise, self.steps) else { return true };
        *self = Self { tortoise, steps };
        false
    }

    /// Strict walks report the detecting tail and use the count for quit polls.
    pub(crate) fn checked_step(&mut self, tail: Value) -> std::result::Result<i64, Fault> {
        if self.cycle(tail) { return Err(Fault::Circular(tail)); }
        Ok(self.steps)
    }
}

/// Where GNU `FOR_EACH_TAIL` (lisp.h) stops on LIST.
pub(crate) enum TailEnd {
    /// A proper list of this many conses.
    Proper(usize),
    /// The non-nil, non-cons terminator; GNU `CHECK_LIST_END (tail, tail)`.
    Dotted(Value),
    /// The tail at which GNU's Brent check fired: `circular_list (tail)`.
    Circular(Value),
}

/// Legacy primitives whose arity failure reports GNU's
/// `(wrong-number-of-arguments #<subr NAME> COUNT)` (eval.c `funcall_subr`).
pub(crate) fn reports_subr_arity(p: Primitive) -> bool {
    use Primitive as Op;
    matches!(
        p,
        Op::Car | Op::Cdr | Op::Cons | Op::Length | Op::Nreverse | Op::Null | Op::Stringp | Op::Eq | Op::Memq | Op::Nth | Op::DeepEqual
            | Op::FormatModeLine | Op::Featurep | Op::Provide | Op::Consp | Op::CarSafe | Op::Symbolp
    )
}

impl Vm {
    /// Classify the end of LIST without signalling.
    pub(crate) fn gnu_tails(&self, list: Value) -> TailEnd {
        let mut tail = list;
        let mut walk = TailWalk::new(list);
        let mut count = 0usize;
        while tail.tag_is(3) {
            let Ok((_, cdr)) = self.cons_pair(tail) else { break };
            count += 1;
            tail = cdr;
            if walk.cycle(tail) {
                return TailEnd::Circular(tail);
            }
        }
        if tail == Value::NIL { TailEnd::Proper(count) } else { TailEnd::Dotted(tail) }
    }

    fn is_array(&self, v: Value) -> bool {
        self.str_view(v).is_some() || matches!(self.object_if(v), Some(data::Object::Vector(_) | data::Object::BoolVector(_)))
    }

    /// GNU's condition for a failed call of a bulk-verified core primitive,
    /// recomputed from the arguments still in `stack[start..start + argc]`.
    /// `None` leaves the call to the shared legacy mapping.
    pub(super) fn core_condition(
        &self,
        p: Primitive,
        start: usize,
        argc: usize,
        error: &str,
    ) -> Option<Fault> {
        use Primitive::{Append, Length, Member, Memq, Nreverse};
        if error == "wrong primitive arity" && reports_subr_arity(p) {
            return Some(Fault::WrongNumberOfArguments(p.value(), Value::integer(argc).ok()?));
        }
        let arg = |i: usize| if i < argc { self.mutator.stack[start + i] } else { Value::NIL };
        match p {
            // fns.c Flength / list_length.
            Length => {
                let x = arg(0);
                Some(match self.gnu_tails(x) {
                    TailEnd::Dotted(t) if x.tag_is(3) => Fault::Wrong("listp", t),
                    TailEnd::Circular(t) => Fault::Circular(t),
                    _ => Fault::Wrong("sequencep", x),
                })
            }
            // The image refusal has its own escape. Fnreverse otherwise
            // reports SEQ itself, even when it is already partly reversed.
            Nreverse if error == crate::frozen::READ_ONLY => None,
            Nreverse => {
                let x = arg(0);
                Some(if error.contains("circular") {
                    Fault::Circular(x)
                } else if x.tag_is(3) {
                    Fault::Wrong("listp", x)
                } else {
                    Fault::Wrong("arrayp", x)
                })
            }
            Memq if error.contains("circular") => self.circular_tail_fault(arg(1)),
            Member if error == "circular list" => self.circular_tail_fault(arg(1)),
            // concat_to_list checks each argument but the last, in order.
            Append => (0..argc.saturating_sub(1)).find_map(|i| self.append_fault(arg(i))),
            _ => None,
        }
    }

    fn circular_tail_fault(&self, list: Value) -> Option<Fault> {
        let TailEnd::Circular(tail) = self.gnu_tails(list) else { return None };
        Some(Fault::Circular(tail))
    }

    fn append_fault(&self, value: Value) -> Option<Fault> {
        if value == Value::NIL || self.is_array(value) {
            return None;
        }
        if !value.tag_is(3) {
            return Some(Fault::Wrong("sequencep", value));
        }
        // concat_to_list copies the car before starting its tortoise at the cdr.
        let rest = self.cons_pair(value).map_or(Value::NIL, |(_, cdr)| cdr);
        match self.gnu_tails(rest) {
            TailEnd::Proper(_) => None,
            TailEnd::Dotted(t) => Some(Fault::Wrong("listp", t)),
            TailEnd::Circular(t) => Some(Fault::Circular(t)),
        }
    }

    /// The rest of `core_nreverse`'s walk, from a restart of Brent's check
    /// that set SLOW to FAST with a power of `KERNEL_CHUNK`, after
    /// `KERNEL_CHUNK` - 1 steps: the same steps, polled at each
    /// `KERNEL_CHUNK` of the whole walk, the first of them the next step
    /// (`Vm::kernel_poll`), which writes nothing. Ok at the walk's end or at
    /// the cycle it found.
    #[cold]
    #[inline(never)]
    fn brent_polled<const SCOPED: bool>(&mut self, seq: Value, mut slow: Value, mut fast: Value) -> Result<()> {
        let (mut power, mut lam, mut until_poll) = (crate::quit::KERNEL_CHUNK, 0usize, 1usize);
        while fast.tag_is(3) {
            if Self::image_value(fast) {
                return Err(self.refuse_read_only(seq));
            }
            fast = self.conses[fast.index(3)?].1;
            lam += 1;
            // Asked before the cycle check: a step that finds the cycle is
            // still one of the walk's, and a press waiting then quits.
            until_poll -= 1;
            if until_poll == 0 {
                until_poll = crate::quit::KERNEL_CHUNK;
                self.kernel_poll::<SCOPED>()?;
            }
            if fast == slow {
                break;
            }
            if lam == power {
                (slow, power, lam) = (fast, power * 2, 0);
            }
        }
        Ok(())
    }

    /// fns.c Fnreverse. SCOPED: called by the engine's own call target
    /// (`Vm::kernel_poll`).
    fn nreverse_list<const SCOPED: bool>(&mut self, seq: Value) -> Result<Value> {
        // Romacs contract (tests/gc.rs, tests/image_startup.rs): an image
        // cons is never written and the refusal precedes every write.
        // Image edges reach only image objects, so the private prefix ends
        // at the first image cons; Brent's walk finds it, a private end or
        // a private cycle in bounded steps without mutating.
        let (mut slow, mut fast, mut power, mut lam) = (seq, seq, 1usize, 0usize);
        while fast.tag_is(3) {
            if Self::image_value(fast) {
                return Err(self.refuse_read_only(seq));
            }
            fast = self.conses[fast.index(3)?].1;
            lam += 1;
            if fast == slow {
                break;
            }
            if lam == power {
                (slow, power, lam) = (fast, power * 2, 0);
                // A walk past a chunk goes on polled.
                if power == crate::quit::KERNEL_CHUNK {
                    self.brent_polled::<SCOPED>(seq, slow, fast)?;
                    break;
                }
            }
        }
        let mut prev = Value::NIL;
        let mut tail = seq;
        // NOPOLL: the list's length, which the polled walk above bounded; the reversal writes as it goes,
        // and GNU's Fnreverse stops it only at rarely_quit.
        while tail.tag_is(3) {
            let i = tail.index(3)?;
            let next = self.conses[i].1;
            // "If SEQ contains a cycle, attempting to reverse it in-place
            // will inevitably come back to SEQ."
            if next == seq {
                return Err("circular list".into());
            }
            self.conses.set_cdr(i, prev);
            prev = tail;
            tail = next;
        }
        if tail != Value::NIL {
            return Err("list required".into());
        }
        Ok(prev)
    }

    /// The characters of multibyte string SEQ in reverse order, in their
    /// internal form: read, then written, a part at a time, polled between
    /// parts (`Vm::kernel_poll`). It makes a new string, so a quit leaves
    /// SEQ as it was.
    fn reversed_characters<const SCOPED: bool>(&mut self, seq: Value) -> Result<Vec<u8>> {
        const PART: usize = crate::quit::KERNEL_CHUNK;
        let (mut chars, mut read) = (Vec::new(), 0);
        loop {
            let text = self.str_view(seq).ok_or("string required")?;
            let bytes = text.bytes();
            if read == 0 { chars.reserve(text.len()); }
            let part = crate::lstring::byte_parts(&bytes[read..], true, PART).next().unwrap_or_default();
            chars.extend(crate::lstring::chars_of(part, true));
            read += part.len();
            if read >= bytes.len() { break; }
            self.kernel_poll::<SCOPED>()?;
        }
        let mut out = Vec::with_capacity(read);
        let mut buf = [0u8; 8];
        for (k, run) in chars.rchunks(PART).enumerate() {
            if k > 0 { self.kernel_poll::<SCOPED>()?; }
            for &c in run.iter().rev() {
                let n = crate::lstring::char_string(c, &mut buf);
                out.extend_from_slice(&buf[..n]);
            }
        }
        Ok(out)
    }

    pub(super) fn core_nreverse<const SCOPED: bool>(&mut self, seq: Value) -> Result<Value> {
        if seq == Value::NIL {
            return Ok(seq);
        }
        if seq.tag_is(3) {
            return self.nreverse_list::<SCOPED>(seq);
        }
        if let Some(text) = self.str_view(seq) {
            // Freverse: a fresh string; unibyte exactly when chars == bytes.
            let unibyte = text.len() == text.bytes().len();
            let multibyte = !unibyte && text.is_multibyte();
            let bytes = if multibyte {
                self.reversed_characters::<SCOPED>(seq)?
            } else {
                text.bytes().iter().rev().copied().collect::<Vec<u8>>()
            };
            return Ok(self.make_lisp_string(bytes, multibyte));
        }
        if Self::image_value(seq) {
            return Err(self.refuse_read_only(seq));
        }
        let index = seq.index_if(0).and_then(|i| i.checked_sub(1));
        if let Some(i) = index
            && let Some(data::Object::Vector(v)) = self.objects.get(i)
        {
            let n = v.len();
            self.objects.elements_mut(i, 0..n).map_err(|_| "array required")?.reverse();
            return Ok(seq);
        }
        if let Some(data::Object::BoolVector(bits)) = index.and_then(|i| self.objects.get_entry_mut(i)) {
            // NOPOLL: half the bool-vector's length, swapped in place: a quit halfway would leave it half
            // reversed (a3 REPORT C8, known list).
            for i in 0..bits.len / 2 {
                let j = bits.len - 1 - i;
                let left = bits.get(i).unwrap();
                let right = bits.get(j).unwrap();
                bits.set(i, right);
                bits.set(j, left);
            }
            return Ok(seq);
        }
        Err("array required".into())
    }
}

#[cfg(test)]
mod tests {
    use super::{TailEnd, Value, Vm};

    #[test]
    fn a_cycle_after_a_prefix_reports_the_tail_chosen_at_step_4096() {
        let mut vm = Vm::new();
        let ring: Vec<_> = (0..6).map(|_| vm.alloc_cons(Value::NIL, Value::NIL)).collect();
        for (&left, &right) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let at = vm.writable_cons(left).unwrap();
            vm.conses.set_cdr(at, right);
        }
        let head = vm.alloc_cons(Value::TRUE, ring[0]);
        // The first step reaches ring[0]. Step 4096 reaches ring[3].
        assert!(matches!(vm.gnu_tails(head), TailEnd::Circular(tail) if tail == ring[3]));
    }
}

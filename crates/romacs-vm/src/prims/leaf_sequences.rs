//! GNU fns.c sequence callbacks. All state crossing Lisp calls is traced.
use super::{Fault, Leaf, Next, Step, Value, leaf};
use std::cmp::Ordering;
use romacs_core::timsort::{Need, Register, REGISTERS, Slices, TimSort};

#[inline]
fn number(n: usize) -> Value {
    Value::fixnum(n as i64).expect("sequence index")
}
fn index(v: Value) -> usize {
    v.integer_value().expect("saved index") as usize
}

// The sort's state, saved across each call to Lisp: the input, the
// predicate, the key function, :reverse, :in-place, the work vector, the
// input's length, and the key being made. The work vector holds the
// machine's registers (`TimSort::save`) and merge stack (`TimSort::stack`),
// as fixnums, then a key and an item for each element, then the merges'
// scratch (`TimSort::scratch`).
const WORK: usize = 5;
const STATE: usize = 7;

impl Register for Value {
    #[inline]
    fn get(self) -> usize {
        self.integer_value().and_then(|i| usize::try_from(i).ok()).unwrap_or(0)
    }
    #[inline]
    fn of(value: usize) -> Self {
        number(value)
    }
}
/// Where the work vector's elements start, for N of them.
fn sort_elements(n: usize) -> usize {
    REGISTERS + TimSort::stack(n)
}

defsubr! { name = "sort", gnu = "fns.c:2447", effect = Global,
fn sort(cx, sequence: Value; rest options) -> Step {
    let (mut lessp, mut key, mut reverse, mut inplace) = (Value::NIL, Value::NIL, Value::NIL, Value::NIL);
    if options.len() == 1 {
        lessp = options[0];
        inplace = Value::TRUE;
    } else if !options.len().is_multiple_of(2) {
        return Err(Fault::Error("Invalid argument list".into()));
    } else {
        for pair in options.chunks_exact(2) {
            let name = pair[0];
            match name {
                name if name == cx.intern(":lessp") => lessp = pair[1],
                name if name == cx.intern(":key") => key = pair[1],
                name if name == cx.intern(":reverse") => reverse = pair[1],
                name if name == cx.intern(":in-place") => inplace = pair[1],
                _ => {
                    let condition = cx.intern("error");
                    let message = cx.string("Invalid keyword argument");
                    let data = cx.cons(pair[0], Value::NIL);
                    let data = cx.cons(message, data);
                    return Err(Fault::Signal(condition, data));
                }
            }
        }
    }
    if sequence == Value::NIL { return Ok(Step::Done(sequence)); }
    let mut values = if cx.pair(sequence).is_some() {
        sort_list_values(cx, sequence)?
    } else { cx.vector_values(sequence).map_err(|_| Fault::Wrong("list-or-vector-p", sequence))? };
    if values.is_empty() { return Ok(Step::Done(sequence)); }
    // GNU sort.c reverses the input before computing keys, then reverses
    // the sorted result, which keeps a reversed sort stable.
    if reverse != Value::NIL { values.reverse(); }
    let n = values.len();
    let mut work = vec![number(0); sort_elements(n)];
    work.extend(values.iter().flat_map(|&v| [v, v]));
    work.resize(sort_elements(n) + 2 * (n + TimSort::scratch(n)), Value::NIL);
    let work = cx.vector_from(work);
    if lessp == Value::NIL { lessp = cx.intern("value<"); }
    let state = vec![sequence, lessp, key, reverse, inplace, work, number(n), number(0)];
    if n < 2 { return sort_finish(cx, &state, values); }
    sort_key(cx, state)
}}
/// The elements of the list SEQUENCE, a circular one signalled (Brent's
/// cycle detection, as GNU's `FOR_EACH_TAIL`). Nothing is written yet:
/// polled anywhere.
fn sort_list_values(cx: &mut Leaf<'_>, sequence: Value) -> std::result::Result<Vec<Value>, Fault> {
    let mut values = Vec::new();
    let (mut tail, mut tortoise, mut power, mut walked) = (sequence, sequence, 1_usize, 0_usize);
    let mut steps = crate::quit::Steps::default();
    while let Some((car, cdr)) = cx.pair(tail) {
        if steps.tick() { cx.quittable(Leaf::native_poll)?; }
        values.push(car);
        tail = cdr;
        if tail == tortoise { return Err(Fault::Circular(sequence)); }
        walked += 1;
        if walked == power { (tortoise, power, walked) = (tail, power << 1, 0); }
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", tail)); }
    Ok(values)
}
fn sort_key(cx: &mut Leaf<'_>, state: Vec<Value>) -> Next {
    let (n, i) = (index(state[6]), index(state[STATE]));
    if state[2] == Value::NIL || state[2] == cx.intern("identity") || i == n {
        return sort_keys_made(cx, &state);
    }
    let element = cx.vector_get(state[WORK], number(sort_elements(n) + 2 * i + 1))?;
    Ok(Step::Call { f: state[2], args: vec![element], then: sort_keyed, saved: state })
}
fn sort_keyed(cx: &mut Leaf<'_>, value: Value, saved: &[Value]) -> Next {
    let mut state = saved.to_vec();
    let i = index(state[STATE]);
    cx.vector_set(state[WORK], number(sort_elements(index(state[6])) + 2 * i), value)?;
    state[STATE] = number(i + 1);
    sort_key(cx, state)
}
/// The keys made: sorted natively where the predicate allows, else by
/// GNU's timsort, calling the predicate.
fn sort_keys_made(cx: &mut Leaf<'_>, state: &[Value]) -> Next {
    // Its sort stops consistently: the input is written only at the end.
    if let Some(values) = cx.quittable(|cx| sort_native(cx, state))? {
        return sort_finish(cx, state, values);
    }
    sort_step(cx, state, None)
}
fn sort_compared(cx: &mut Leaf<'_>, before: Value, saved: &[Value]) -> Next {
    sort_step(cx, saved, Some(before != Value::NIL))
}
/// The machine started, or resumed with the predicate's ANSWER: the
/// predicate called on the two keys it compares next, or the sort finished.
fn sort_step(cx: &mut Leaf<'_>, state: &[Value], answer: Option<bool>) -> Next {
    let work = cx.vector_slots_mut(state[WORK])?;
    match sort_turn(work, index(state[6]), answer)? {
        Ok(keys) => {
            let (args, saved) = (cx.step_vec(&keys), cx.step_vec(state));
            Ok(Step::Call { f: state[1], args, then: sort_compared, saved })
        }
        Err(values) => sort_finish(cx, state, values),
    }
}
/// One turn of the machine in WORK, for N elements: the keys it compares
/// next, its registers saved, or the items in order.
fn sort_turn(work: &mut [Value], n: usize, answer: Option<bool>) -> std::result::Result<std::result::Result<[Value; 2], Vec<Value>>, Fault> {
    let (registers, elements) = work.split_at_mut(sort_elements(n));
    let (registers, stack) = registers.split_first_chunk_mut::<REGISTERS>().ok_or_else(|| Fault::Error("sort: no machine to resume".into()))?;
    let (machine, need) = match answer {
        None => TimSort::start(n),
        Some(answer) => {
            let mut saved = [0; REGISTERS];
            for k in 0..REGISTERS {
                saved[k] = registers[k].get();
            }
            let mut machine = TimSort::load(&saved).ok_or_else(|| Fault::Error("sort: no machine to resume".into()))?;
            let need = machine.resume(&mut Slices { v: elements.as_chunks_mut::<2>().0, stack }, answer);
            (machine, need)
        }
    };
    let Need::Compare(x, y) = need else {
        return Ok(Err(elements[..2 * n].iter().skip(1).step_by(2).copied().collect()));
    };
    let saved = machine.save();
    for k in 0..REGISTERS {
        registers[k] = Value::of(saved[k]);
    }
    Ok(Ok([elements[2 * x], elements[2 * y]]))
}
/// A stable sort of ORDER by COMPARE that polls as it goes: runs of RUN
/// elements sorted alone, then coalesced or merged pairwise. Nothing
/// outside ORDER is written.
pub(crate) fn sort_polled<T: Copy>(cx: &mut Leaf<'_>, order: &mut Vec<T>, run: usize,
                        mut compare: impl FnMut(&mut Leaf<'_>, &T, &T) -> Ordering) -> std::result::Result<(), Fault> {
    if order.is_empty() {
        return Ok(());
    }
    if order.len() <= run {
        return sort_run(cx, order, &mut compare);
    }
    if sort_monotone_run(cx, order, run, &mut compare)? {
        return Ok(());
    }
    let mut ends = sort_run_ends(cx, order, run, &mut compare)?;
    if ends.is_empty() {
        return Ok(());
    }
    let mut other = Vec::with_capacity(order.len());
    while ends.len() > 1 {
        other.clear();
        let mut start = 0;
        for pair in (0..ends.len()).step_by(2) {
            let mid = ends[pair];
            let end = ends.get(pair + 1).copied().unwrap_or(mid);
            merge_sort_runs(cx, &order[start..end], &mut other, mid - start, run, &mut compare)?;
            ends[pair / 2] = end;
            start = end;
        }
        std::mem::swap(order, &mut other);
        ends.truncate(ends.len().div_ceil(2));
    }
    Ok(())
}

fn sort_run<T>(cx: &mut Leaf<'_>, run: &mut [T],
               compare: &mut impl FnMut(&mut Leaf<'_>, &T, &T) -> Ordering) -> std::result::Result<(), Fault> {
    run.sort_by(|a, b| compare(cx, a, b));
    cx.native_poll()
}

fn sort_monotone_run<T>(cx: &mut Leaf<'_>, order: &mut [T], run: usize,
                        compare: &mut impl FnMut(&mut Leaf<'_>, &T, &T) -> Ordering) -> std::result::Result<bool, Fault> {
    // Reversing a run with equal keys would reverse their stable order.
    let descending = compare(cx, &order[1], &order[0]) == Ordering::Less;
    for (i, pair) in order.windows(2).enumerate().skip(1) {
        if (compare(cx, &pair[1], &pair[0]) == Ordering::Less) != descending {
            return Ok(false);
        }
        if (i + 1).is_multiple_of(run) {
            cx.native_poll()?;
        }
    }
    cx.native_poll()?;
    if !descending {
        return Ok(true);
    }
    let (left, right) = order.split_at_mut(order.len() / 2);
    for (front, back) in left.chunks_mut(run).zip(right.rchunks_mut(run)) {
        for (a, b) in front.iter_mut().zip(back.iter_mut().rev()) {
            std::mem::swap(a, b);
        }
        cx.native_poll()?;
    }
    Ok(true)
}

/// Only a disordered boundary needs a run endpoint.
fn sort_run_ends<T: Copy>(cx: &mut Leaf<'_>, order: &mut [T], run: usize,
                         compare: &mut impl FnMut(&mut Leaf<'_>, &T, &T) -> Ordering) -> std::result::Result<Vec<usize>, Fault> {
    let mut ends = Vec::new();
    let mut last = None;
    for (i, chunk) in order.chunks_mut(run).enumerate() {
        sort_run(cx, chunk, compare)?;
        if let Some(last) = last
            && compare(cx, &chunk[0], &last) == Ordering::Less
        {
            ends.push(i * run);
        }
        last = chunk.last().copied();
    }
    if !ends.is_empty() {
        ends.push(order.len());
    }
    Ok(ends)
}

fn merge_sort_runs<T: Copy>(cx: &mut Leaf<'_>, source: &[T], target: &mut Vec<T>, mid: usize, run: usize,
                            compare: &mut impl FnMut(&mut Leaf<'_>, &T, &T) -> Ordering) -> std::result::Result<(), Fault> {
    let (mut left, mut right) = (0, mid);
    let start = target.len();
    while left < mid && right < source.len() {
        // Stable: the right element goes first only when strictly less.
        if compare(cx, &source[right], &source[left]) == Ordering::Less {
            target.push(source[right]);
            right += 1;
        } else {
            target.push(source[left]);
            left += 1;
        }
        if (target.len() - start).is_multiple_of(run) {
            cx.native_poll()?;
        }
    }
    let rest = if left < mid { &source[left..mid] } else { &source[right..] };
    for chunk in rest.chunks(run) {
        target.extend_from_slice(chunk);
        cx.native_poll()?;
    }
    Ok(())
}

/// Fixnums a sort's run holds between two polls: about 10 ms.
const SORT_RUN: usize = 1 << 18;
/// Strings a run holds: a comparison reads both strings' text, about six
/// times a fixnum's, so about 15 ms.
const STRING_RUN: usize = 1 << 14;
/// The bytes of its longest key a string run may hold: [`STRING_RUN`]
/// keys of 16 bytes.
const STRING_BYTES: usize = STRING_RUN * 16;

/// The orders `sort_native` takes natively: by string, or by fixnum
/// ascending (`<`, `value<`) or descending (`>`).
enum Native { Strings, Ascending, Descending }

/// The native order of a predicate that resolves to a builtin subr, when
/// every key is of a type it compares without signaling. GNU sort.c marks
/// this point as where keys would be checked for faster comparison. The
/// items in order, or None for the general path.
fn sort_native(cx: &mut Leaf<'_>, state: &[Value]) -> std::result::Result<Option<Vec<Value>>, Fault> {
    // The predicate resolved as a call would: aliases followed, `t`'s cell
    // too; a macro (`(macro . F)`, rebuilt from the slot's flag), an
    // autoload or a void cell ends the walk, and the general path calls
    // it, signalling as GNU does.
    let mut f = state[1];
    let mut name = None;
    for _ in 0..64 {
        if let Some(found) = crate::prim::name(f) { name = Some(found); break; }
        if !matches!(cx.kind(f), leaf::Kind::Symbol) { return Ok(None); }
        match cx.symbol_definition(f) { Ok(next) if next != Value::NIL => f = next, _ => return Ok(None) }
    }
    let n = index(state[6]);
    let work = cx.vector_slots(state[WORK]).ok_or_else(|| Fault::Wrong("vectorp", state[WORK]))?;
    let elements = &work[sort_elements(n)..sort_elements(n) + 2 * n];
    let (keys, items): (Vec<Value>, Vec<Value>) = elements.chunks_exact(2).map(|pair| (pair[0], pair[1])).unzip();
    let fixnums = || keys.iter().all(|k| k.integer_value().is_some());
    let strings = |symbols: bool| keys.iter().all(|&k| {
        matches!(cx.kind(k), leaf::Kind::String | leaf::Kind::Bytes)
            || symbols && matches!(cx.kind(k), leaf::Kind::Symbol)
    });
    let native = match name {
        Some("string-lessp") if strings(true) => Native::Strings,
        Some("value<") if strings(false) => Native::Strings,
        Some("<" | "value<") if fixnums() => Native::Ascending,
        Some(">") if fixnums() => Native::Descending,
        _ => return Ok(None),
    };
    // The keys' order, sorted with no Lisp to poll: polled between runs
    // (`sort_polled`), nothing written to the input before it ends.
    let mut order: Vec<usize> = (0..keys.len()).collect();
    // Fixnum keys read once, not at each comparison.
    let ints = || -> Vec<i64> { keys.iter().map(|k| k.integer_value().expect("checked fixnums")).collect() };
    // Each a stable sort: keys neither before the other keep their order,
    // as GNU's stable sort keeps them for any predicate.
    match native {
        // Validated above, so the comparison cannot fail.
        Native::Strings => { let run = string_run(cx, &keys); sort_polled(cx, &mut order, run, |cx, a, b| cx.string_order(keys[*a], keys[*b]).unwrap_or(std::cmp::Ordering::Equal))?; }
        Native::Ascending => { let ints = ints(); sort_polled(cx, &mut order, SORT_RUN, |_, a, b| ints[*a].cmp(&ints[*b]))?; }
        Native::Descending => { let ints = ints(); sort_polled(cx, &mut order, SORT_RUN, |_, a, b| ints[*b].cmp(&ints[*a]))?; }
    }
    // The items in that order: a random read of each, polled as it goes.
    let mut sorted = Vec::with_capacity(order.len());
    let mut steps = crate::quit::Steps::default();
    for from in order {
        if steps.tick() { cx.native_poll()?; }
        sorted.push(items[from]);
    }
    Ok(Some(sorted))
}
/// The strings a sort's run holds between two polls: [`STRING_RUN`] for
/// short keys, fewer as the longest key grows, since a comparison reads up
/// to the shorter key and a run may gather the longest ones, down to one
/// for keys of megabytes (romacs#345). A single comparison is not polled.
fn string_run(cx: &Leaf<'_>, keys: &[Value]) -> usize {
    let longest = keys.iter().map(|&k| cx.with_text(k, |text| text.bytes.len()).unwrap_or(0)).max().unwrap_or(0);
    (STRING_BYTES / longest.max(1)).clamp(1, STRING_RUN)
}
/// The input sorted as VALUES, its items in order: written in place, or
/// a new list or vector.
fn sort_finish(cx: &mut Leaf<'_>, state: &[Value], mut values: Vec<Value>) -> Next {
    if state[3] != Value::NIL {
        values.reverse();
    }
    let original = state[0];
    let result = if state[4] != Value::NIL {
        if cx.pair(original).is_some() {
            let mut tail = original;
            // NOPOLL: the list's length, one store each; a quit would leave
            // it half sorted.
            for value in values {
                let Some((_, cdr)) = cx.pair(tail) else { break };
                cx.setcar(tail, value)?;
                tail = cdr;
            }
        } else {
            for (i, value) in values.into_iter().enumerate() {
                cx.vector_set(original, number(i), value)?;
            }
        }
        original
    } else if cx.pair(original).is_some() {
        values
            .into_iter()
            .rev()
            .fold(Value::NIL, |tail, car| cx.cons(car, tail))
    } else {
        cx.vector_from(values)
    };
    Ok(Step::Done(result))
}

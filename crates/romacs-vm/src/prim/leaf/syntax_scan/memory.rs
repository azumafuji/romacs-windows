//! Continuation vectors shared by the first scan and its reruns after Lisp.
//! Positions are characters. Rebuild byte offsets in the current text.
use super::{Kept, Listing, Op, ParseState, Pos, ScanArgs, Value, scan};

/// A scan's memory: the first run's BEGV, ZV and point, coerced FROM and
/// TO, its variables as flags, a forward list scan's steps left before it
/// hands over to the summaries (-1 once it has, `Listing`), its initial
/// parse state (`state_memory`), then where it stopped (`suspended_memory`
/// for a parse, `scan_memory` for another scan); nothing when it stopped
/// before reading. After the handover slot, the id of the leaf read the
/// stop carries for the rerun (`MEMORY_SUSPENSION`).
const MEMORY_STATE: usize = 8;
/// Where a scan's memory keeps the id of the leaf read it carries.
const MEMORY_SUSPENSION: usize = 7;
/// Where a scan's memory keeps its steps left before handing over.
const MEMORY_HANDOVER: usize = 6;

pub(super) fn int(v: Value) -> i64 {
    v.integer_value().expect("saved scan input")
}

pub(super) fn flags(memory: &[Value]) -> i64 { int(memory[5]) }
pub(super) fn handover(memory: &[Value]) -> i64 { int(memory[MEMORY_HANDOVER]) }
pub(super) fn suspension(memory: &[Value]) -> i64 { int(memory[MEMORY_SUSPENSION]) }

pub(super) fn initial_parse(memory: &[Value]) -> (i64, i64, ParseState) {
    let state = memory_state(&memory[MEMORY_STATE..]);
    (int(memory[3]), int(memory[4]), state)
}

pub(super) fn restore(op: Op, memory: &[Value], pos: impl Fn(i64) -> Pos) -> ((Pos, Pos, Pos), Option<Kept>) {
    let tail = MEMORY_STATE + 12 + usize::try_from(int(memory[MEMORY_STATE + 11])).expect("saved levels");
    let kept = (tail < memory.len()).then(|| {
        if matches!(op, Op::ParsePartialSexp) {
            Kept::Parse(Box::new(memory_suspended(&memory[tail..], &pos)))
        } else {
            Kept::Scan(Box::new(memory_scan(&memory[tail..], &pos)))
        }
    });
    ((pos(int(memory[0])), pos(int(memory[1])), pos(int(memory[2]))), kept)
}

pub(super) fn save(call: &ScanArgs<'_>, (begv, zv, point): (Pos, Pos, Pos), listing: &Listing, kept: Option<Kept>) -> Vec<Value> {
    let fixnum = |n: i64| Value::integer(n).expect("fixnum");
    let (from, to, state) = match &call.parse {
        Some((from, to, _, _, _, state)) => (fixnum(*from), fixnum(*to), state.clone()),
        None => (Value::NIL, Value::NIL, ParseState::default()),
    };
    let mut values: Vec<Value> = vec![fixnum(begv.char), fixnum(zv.char), fixnum(point.char), from, to, fixnum(call.flags),
                                      fixnum(listing.memory()), fixnum(listing.suspension_memory())];
    values.extend(state_memory(&state));
    match kept {
        Some(Kept::Parse(suspended)) => values.extend(suspended_memory(&suspended)),
        Some(Kept::Scan(scan)) => values.extend(scan_memory(&scan)),
        None => {}
    }
    values
}

/// The index of ITEM in ALL, as a fixnum.
fn label_code<T: PartialEq>(all: &[T], item: &T) -> Value {
    let index = all.iter().position(|label| label == item).expect("a listed label");
    Value::integer(i64::try_from(index).expect("label index")).expect("fixnum")
}

/// A stopped parse as fixnums: its label, its locals (positions as
/// characters), its levels, its comment scan if it stopped in one, then its
/// parse state (`state_memory`).
fn suspended_memory(suspended: &scan::Suspended) -> Vec<Value> {
    let fixnum = |n: i64| Value::integer(n).expect("fixnum");
    let count = |n: usize| fixnum(i64::try_from(n).expect("count"));
    let l = &suspended.locals;
    let mut values = vec![label_code(&scan::At::ALL, &suspended.at)];
    values.extend([l.from.char, l.prev_from.char, i64::from(l.prev_from_syntax), i64::from(l.prev_prev_from_syntax),
        l.depth, l.mindepth, l.maxdepth, i64::from(l.in_symbol), l.symbol_prev, i64::from(l.spent)].map(fixnum));
    values.push(count(l.levels.len()));
    values.extend(l.levels.iter().flat_map(|level| [fixnum(level.last), fixnum(level.prev)]));
    values.extend(forw_memory(suspended.forw.as_ref()));
    values.extend(state_memory(&suspended.state));
    values
}

/// A stopped comment scan as six fixnums, nil for none.
fn forw_memory(forw: Option<&scan::Forw>) -> Vec<Value> {
    let fixnum = |n: i64| Value::integer(n).expect("fixnum");
    let Some(f) = forw else { return vec![Value::NIL] };
    let mut values = vec![label_code(&scan::ForwAt::ALL, &f.at)];
    values.extend([f.from.char, f.nesting, i64::from(f.syntax), i64::from(f.code), i64::from(f.prev_syntax)].map(fixnum));
    values
}

/// `forw_memory` read back.
fn memory_forw(values: &[Value], pos: impl Fn(i64) -> Pos) -> Option<scan::Forw> {
    if values[0] == Value::NIL { return None; }
    let int = |i: usize| values[i].integer_value().expect("saved comment scan");
    let syntax = |i: usize| i32::try_from(int(i)).expect("saved syntax");
    let at = scan::ForwAt::ALL[usize::try_from(int(0)).expect("saved label")];
    Some(scan::Forw { at, from: pos(int(1)), nesting: int(2), syntax: syntax(3), code: syntax(4), prev_syntax: syntax(5) })
}

/// A stopped `scan-lists`, `scan-sexps` or `forward-comment` as fixnums:
/// its label, its locals (positions as characters), then its comment scan.
fn scan_memory(s: &scan::Scan) -> Vec<Value> {
    let mut values = vec![label_code(&scan::ScanAt::ALL, &s.at)];
    values.extend([s.from.char, s.count, s.depth, s.min_depth, i64::from(s.mathexit), s.last_good, i64::from(s.c),
        i64::from(s.syntax), i64::from(s.code), i64::from(s.comstyle), i64::from(s.comnested), s.mark.char]
        .map(|n| Value::integer(n).expect("fixnum")));
    values.extend(forw_memory(s.forw.as_ref()));
    values
}

/// `scan_memory` read back, POS giving a character's position.
fn memory_scan(values: &[Value], pos: impl Fn(i64) -> Pos) -> scan::Scan {
    let int = |i: usize| values[i].integer_value().expect("saved scan");
    let syntax = |i: usize| i32::try_from(int(i)).expect("saved syntax");
    scan::Scan {
        at: scan::ScanAt::ALL[usize::try_from(int(0)).expect("saved label")],
        from: pos(int(1)), count: int(2), depth: int(3), min_depth: int(4), mathexit: int(5) != 0, last_good: int(6),
        c: u32::try_from(int(7)).expect("saved character"), syntax: syntax(8), code: syntax(9), comstyle: syntax(10),
        comnested: int(11) != 0, mark: pos(int(12)), forw: memory_forw(&values[13..], pos), low: 0, assigned: None,
    }
}

/// `suspended_memory` read back, POS giving a character's position.
fn memory_suspended(values: &[Value], pos: impl Fn(i64) -> Pos) -> scan::Suspended {
    let int = |i: usize| values[i].integer_value().expect("saved parse");
    let syntax = |i: usize| i32::try_from(int(i)).expect("saved syntax");
    let label = |i: usize| usize::try_from(int(i)).expect("saved label");
    let levels = usize::try_from(int(11)).expect("saved levels");
    let locals = scan::Locals {
        from: pos(int(1)), prev_from: pos(int(2)), prev_from_syntax: syntax(3), prev_prev_from_syntax: syntax(4),
        depth: int(5), mindepth: int(6), maxdepth: int(7), in_symbol: int(8) != 0, symbol_prev: int(9), spent: int(10) != 0,
        levels: (0..levels).map(|k| scan::Level { last: int(12 + 2 * k), prev: int(13 + 2 * k) }).collect(),
    };
    let at = 12 + 2 * levels;
    let forw = memory_forw(&values[at..], &pos);
    let state = at + if forw.is_some() { 6 } else { 1 };
    scan::Suspended { at: scan::At::ALL[label(0)], locals, state: memory_state(&values[state..]), forw }
}

/// A parse state as eleven fixnums, its open-paren count, then the list.
fn state_memory(state: &ParseState) -> Vec<Value> {
    let fixnum = |n: i64| Value::integer(n).expect("fixnum");
    let mut values: Vec<Value> = [state.depth, i64::from(state.instring), state.incomment, i64::from(state.comstyle),
        i64::from(state.quoted), state.mindepth, state.thislevelstart, state.prevlevelstart, state.location,
        state.comstr_start, i64::from(state.prev_syntax), state.levelstarts.len() as i64].into_iter().map(fixnum).collect();
    values.extend(state.levelstarts.iter().map(|start| start.map_or(Value::NIL, fixnum)));
    values
}
fn memory_state(values: &[Value]) -> ParseState {
    let int = |i: usize| values[i].integer_value().expect("saved parse state");
    let count = int(11) as usize;
    ParseState {
        depth: int(0), instring: int(1) as i32, incomment: int(2), comstyle: int(3) as i32, quoted: int(4) != 0,
        mindepth: int(5), thislevelstart: int(6), prevlevelstart: int(7), location: int(8), comstr_start: int(9),
        prev_syntax: int(10) as i32,
        levelstarts: values[12..12 + count].iter().map(|v| v.integer_value()).collect(),
        ..ParseState::default()
    }
}

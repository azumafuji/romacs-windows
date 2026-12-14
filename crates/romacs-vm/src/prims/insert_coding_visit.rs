//! Finish an insert-file-contents visit and run its Lisp hooks.
use super::{Fault, Leaf, Next, Step, Value, checked_fixnum};
use super::file_error::file_errno;
use super::insert_coding::{
    CODING, EMPTY_UNDO, ERRNO, HANDLER, INSERTED, MODTIME, ORIG, VAL, VISIT,
    cached_closure_then, count, has, modtime_of, restore_point, spread_point,
};

pub(super) fn visited(cx: &mut Leaf<'_>, mut r: Vec<Value>) -> Next {
    spread_point(cx, &mut r)?;
    let native = r[HANDLER] == Value::NIL;
    if r[VISIT] != Value::NIL {
        if has(&r, EMPTY_UNDO) { cx.bset("buffer-undo-list", Value::NIL)?; }
        if native {
            cx.bset("buffer-file-name", r[ORIG])?;
            let modtime = modtime_of(cx, r[MODTIME]);
            cx.fileio_set_modtime(modtime)?;
        }
        cx.set_buffer_modified(Value::NIL, true)?;
        if native {
            // fileio.c:5164-5167: Funlock_file the truename, then the name.
            let truename = cx.variable_or_nil("buffer-file-truename")?;
            if truename != Value::NIL {
                return Ok(Step::Call {
                    f: cx.intern("unlock-file"),
                    args: vec![truename],
                    then: |cx, _, saved| Ok(unlock_name(cx, saved.to_vec())),
                    saved: r,
                });
            }
            return Ok(unlock_name(cx, r));
        }
    }
    unlocked(cx, r)
}

fn unlock_name(cx: &mut Leaf<'_>, r: Vec<Value>) -> Step {
    Step::Call {
        f: cx.intern("unlock-file"),
        args: vec![r[ORIG]],
        then: |cx, _, saved| unlocked(cx, saved.to_vec()),
        saved: r,
    }
}

fn unlocked(cx: &mut Leaf<'_>, r: Vec<Value>) -> Next {
    if r[HANDLER] == Value::NIL {
        let lcsu = cx.intern("last-coding-system-used");
        cx.store_variable(lcsu, r[CODING])?;
    }
    let set_coding = cx.intern("after-insert-file-set-coding");
    if cx.fboundp(set_coding) {
        let args = vec![r[INSERTED], r[VISIT]];
        return Ok(Step::Call { f: set_coding, args, then: coding_set, saved: r });
    }
    format(cx, r)
}

/// `RANGED_FIXNUMP` (0, INSVAL, ZV - PT), else (wrong-type-argument
/// inserted-chars INSVAL).
fn inserted_chars(cx: &mut Leaf<'_>, insval: Value) -> std::result::Result<Value, Fault> {
    let shape = cx.buffer_shape()?;
    let point = cx.point()?;
    match insval.integer_value() {
        Some(n) if (0..=shape.zv - point).contains(&n) => Ok(insval),
        _ => Err(Fault::Wrong("inserted-chars", insval)),
    }
}

fn coding_set(cx: &mut Leaf<'_>, insval: Value, saved: &[Value]) -> Next {
    let mut r = saved.to_vec();
    if insval != Value::NIL { r[INSERTED] = inserted_chars(cx, insval)?; }
    format(cx, r)
}

/// fileio.c:5189: `format-decode' and `after-insert-file-functions' with
/// point motion and modification hooks off:
///   (let ((inhibit-point-motion-hooks t) (inhibit-modification-hooks t))
///     (romacs--insert-file-contents-format 'INSERTED 'VISIT 'EMPTY-UNDO))
fn format(cx: &mut Leaf<'_>, r: Vec<Value>) -> Next {
    let format_decode = cx.intern("format-decode");
    if count(&r) == 0 || !cx.fboundp(format_decode) { return finish(cx, r[INSERTED], &r); }
    cached_closure_then(
        cx,
        "romacs--insert-file-contents-format-wrap",
        "(lambda (romacs--inserted romacs--visit romacs--empty-undo)
           (let ((inhibit-point-motion-hooks t) (inhibit-modification-hooks t))
             (romacs--insert-file-contents-format romacs--inserted romacs--visit romacs--empty-undo)))",
        |_, closure, saved| {
            let empty_undo = Value::from_bool(has(saved, EMPTY_UNDO));
            let args = vec![saved[INSERTED], saved[VISIT], empty_undo];
            Ok(Step::Call { f: closure, args, then: finish, saved: saved.to_vec() })
        },
        r,
    )
}

/// fileio.c:5308-5333: a visited missing file signals now; else
/// (ORIG INSERTED).
fn finish(cx: &mut Leaf<'_>, inserted: Value, r: &[Value]) -> Next {
    restore_point(cx, r)?;
    if r[VAL] != Value::NIL { return Ok(Step::Done(r[VAL])); }
    if let Some(errno) = r[ERRNO].integer_value().filter(|&n| n != 0) {
        let errno = i32::try_from(errno).map_err(|_| Fault::Error("Invalid file errno".into()))?;
        let error = std::io::Error::from_raw_os_error(errno);
        return Err(file_errno(cx, "Opening input file", r[ORIG], &error));
    }
    let tail = cx.cons(inserted, Value::NIL);
    Ok(Step::Done(cx.cons(r[ORIG], tail)))
}

// The format-decode extent's registers: the arguments, the undo list it
// saved, the count before decoding, and FOR_EACH_TAIL's walk over
// `after-insert-file-functions' (lisp.h FOR_EACH_TAIL_INTERNAL: the tail,
// the tortoise, MAX, N and Q).
const F_INSERTED: usize = 0;
const F_EMPTY_UNDO: usize = 2;
const F_OLD_UNDO: usize = 3;
const F_OLD_INSERTED: usize = 4;
const F_TAIL: usize = 5;
const F_TORTOISE: usize = 6;
const F_MAX: usize = 7;
const F_N: usize = 8;
const F_Q: usize = 9;
const F_REGISTERS: usize = 10;

// Internal: the body of fileio.c:5189-5306 inside its bindings.
defsubr! { name = "romacs--insert-file-contents-format", gnu = "fileio.c:5189", effect = Global,
fn insert_file_contents_format(cx, inserted: Value, visit: Value, empty_undo: Value) -> Next {
    let mut f = vec![Value::NIL; F_REGISTERS];
    f[..3].copy_from_slice(&[inserted, visit, empty_undo]);
    // Save the old undo list and record no undo for decoding.
    f[F_OLD_UNDO] = cx.variable_or_nil("buffer-undo-list")?;
    f[F_OLD_INSERTED] = inserted;
    cx.bset("buffer-undo-list", Value::TRUE)?;
    let format_decode = cx.intern("format-decode");
    Ok(Step::Call { f: format_decode, args: vec![Value::NIL, inserted, visit], then: format_decoded, saved: f })
}}

fn format_decoded(cx: &mut Leaf<'_>, insval: Value, saved: &[Value]) -> Next {
    let mut f = saved.to_vec();
    f[F_INSERTED] = inserted_chars(cx, insval)?;
    let tail = cx.variable_or_nil("after-insert-file-functions")?;
    f[F_TAIL] = tail;
    f[F_TORTOISE] = tail;
    f[F_MAX] = Value::expect_fixnum(2);
    f[F_N] = Value::expect_fixnum(0);
    f[F_Q] = Value::expect_fixnum(2);
    walk(cx, f)
}

fn walk(cx: &mut Leaf<'_>, f: Vec<Value>) -> Next {
    match cx.pair(f[F_TAIL]) {
        Some((function, _)) => {
            let args = vec![f[F_INSERTED]];
            Ok(Step::Call { f: function, args, then: hooked, saved: f })
        }
        None => format_done(cx, &f),
    }
}

fn hooked(cx: &mut Leaf<'_>, insval: Value, saved: &[Value]) -> Next {
    let mut f = saved.to_vec();
    if insval != Value::NIL { f[F_INSERTED] = inserted_chars(cx, insval)?; }
    // FOR_EACH_TAIL reads the cdr after the call, then checks for a cycle.
    let (_, tail) = cx.pair(f[F_TAIL]).expect("walked a cons");
    f[F_TAIL] = tail;
    let get = |v: Value| v.integer_value().unwrap();
    let (mut max, mut n, mut q) = (get(f[F_MAX]), get(f[F_N]), get(f[F_Q]));
    q -= 1;
    let check = if q != 0 { true } else {
        n -= 1;
        if 0 < n { true } else {
            max <<= 1;
            q = max;
            n = max >> 16;
            f[F_TORTOISE] = tail;
            false
        }
    };
    (f[F_MAX], f[F_N], f[F_Q]) = (checked_fixnum(max)?, checked_fixnum(n)?, checked_fixnum(q)?);
    if check && cx.pair(tail).is_some() && tail == f[F_TORTOISE] {
        return Err(Fault::Circular(tail));
    }
    walk(cx, f)
}

/// fileio.c:5286-5303: restore the undo list, adjusting its last record
/// for the size change, or start it empty after a first visit.
fn format_done(cx: &mut Leaf<'_>, f: &[Value]) -> Next {
    let old_undo = f[F_OLD_UNDO];
    if f[F_EMPTY_UNDO] == Value::NIL {
        cx.bset("buffer-undo-list", old_undo)?;
        let (inserted, old_inserted) = (f[F_INSERTED].integer_value().unwrap(), f[F_OLD_INSERTED].integer_value().unwrap());
        if inserted != old_inserted && let Some((record, _)) = cx.pair(old_undo) {
            let point = cx.point()?;
            if let Some((beg, end)) = cx.pair(record)
                && beg.integer_value().is_some()
                && end.integer_value() == Some(point + old_inserted) {
                let end = checked_fixnum(point + inserted)?;
                cx.setcdr(record, end)?;
            }
        }
    } else {
        cx.bset("buffer-undo-list", Value::from_bool(old_undo == Value::TRUE))?;
    }
    Ok(Step::Done(f[F_INSERTED]))
}

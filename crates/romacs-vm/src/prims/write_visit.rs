//! Publish a successful write after its handler or unlock has returned.
//! Lisp on that path can wait, and a callback can edit a claimed buffer.
use super::{Fault, Leaf, Next, Step, Value, checked_fixnum};
use super::insert_coding;
use super::fileio::{auto_saving_into_visited, numeric_append};
use super::autosave::auto_saving;

/// Buffer, old and requested names, visit and modified tick. Kept in the
/// continuation beside the coding registers across callbacks and GC.
pub(super) const WIDTH: usize = 5;

pub(super) fn visiting(cx: &Leaf<'_>, visit: Value) -> bool {
    visit == Value::TRUE || cx.is_string(visit)
}

// A file name is a mutable Lisp string. Keep its contents across Lisp
// calls, even if the buffer and the handler use the very same string.
fn name_copy(cx: &mut Leaf<'_>, name: Value) -> Value {
    let Some(view) = cx.string_ref(name) else { return Value::NIL };
    let bytes = view.bytes().to_vec();
    let multibyte = view.is_multibyte();
    cx.make_string(bytes, multibyte)
}

fn same_name(cx: &Leaf<'_>, a: Value, b: Value) -> std::result::Result<bool, Fault> {
    Ok(a == b || (cx.is_string(a) && cx.is_string(b) && cx.string_equal(a, b)?))
}

pub(super) fn begin(cx: &mut Leaf<'_>, file: Value) -> std::result::Result<[Value; WIDTH], Fault> {
    let source = cx.current_buffer()?;
    let name = cx.variable_or_nil("buffer-file-name")?;
    let prior = name_copy(cx, name);
    let target = if same_name(cx, prior, file)? { prior } else { name_copy(cx, file) };
    let (visit, tick) = cx.update_modification(crate::modification::Modification::begin_visit)?;
    let tick = i64::try_from(tick).map_err(|_| Fault::Error("Buffer modification tick overflow".into()))?;
    Ok([source, prior, target, checked_fixnum(visit)?, checked_fixnum(tick)?])
}

/// Defer only the output named by the caller in this buffer. A nested
/// write to another file must still report its own result immediately.
fn pending(cx: &mut Leaf<'_>, output: Value, source: Value) -> std::result::Result<Option<(Value, Value)>, Fault> {
    let pending = cx.variable_or_nil("romacs--pending-visit")?;
    let Some((temp, cell)) = cx.pair(pending) else { return Ok(None) };
    let Some((buffer, record)) = cx.pair(cell) else { return Ok(None) };
    Ok((buffer == source && same_name(cx, temp, output)?).then_some((cell, record)))
}

fn defer(cx: &mut Leaf<'_>, output: Value, before: &[Value]) -> std::result::Result<bool, Fault> {
    let Some((cell, record)) = pending(cx, output, before[0])? else { return Ok(false) };
    // A handler may have delegated this same write to the real
    // primitive. Keep that inner write's newer visit and tick.
    if record == Value::NIL {
        let stamp = cx.cons(before[3], before[4]);
        cx.setcdr(cell, stamp)?;
    }
    Ok(true)
}

enum Publication {
    Done,
    Deferred,
    Edited,
}

/// A later visit owns its own metadata. The timestamp still matters
/// when this write succeeded but there are newer edits left to save.
fn finish(cx: &mut Leaf<'_>, before: &[Value], file: Value, data: Value, output: Value) -> std::result::Result<Publication, Fault> {
    let [source, prior, target, visit, tick] = *before else { unreachable!() };
    if cx.current_buffer()? != source || !cx.is_string(target) || !same_name(cx, target, file)? {
        return Ok(Publication::Done);
    }
    let name = cx.variable_or_nil("buffer-file-name")?;
    if !same_name(cx, prior, name)? { return Ok(Publication::Done); }
    if defer(cx, output, before)? { return Ok(Publication::Deferred); }
    let state = cx.buffer_modification(Value::NIL)?;
    if visit.integer_value() != Some(state.visit) { return Ok(Publication::Done); }
    if data != Value::NIL {
        let time = insert_coding::modtime_of(cx, data);
        cx.fileio_set_modtime(time)?;
    }
    let same = tick.integer_value() == i64::try_from(state.modiff).ok();
    if same {
        cx.set_buffer_modified(Value::NIL, true)?;
    }
    cx.bset("buffer-file-name", file)?;
    Ok(if same { Publication::Done } else { Publication::Edited })
}

// (romacs--file-visit-id): identity of the last visiting write started
// on the current text. It follows the text across buffer-swap-text.
defsubr! { name = "romacs--file-visit-id", gnu = "romacs:files", effect = Reads,
fn file_visit_id(cx) {
    checked_fixnum(cx.buffer_modification(Value::NIL)?.visit)
}}

pub(super) fn handler(cx: &mut Leaf<'_>, f: Value, args: Vec<Value>, visit: Value, file: Value) -> Next {
    if !visiting(cx, visit) { return Ok(Step::Call { f, args, then: handled, saved: vec![] }); }
    let requested = if cx.is_string(visit) { name_copy(cx, visit) } else { file };
    let saved_at = cx.buffer_modification(Value::NIL)?.save_modiff;
    let n = i64::try_from(saved_at).map_err(|_| Fault::Error("Buffer modification tick overflow".into()))?;
    let mut saved = vec![file, args[3], requested, checked_fixnum(n)?];
    saved.extend(begin(cx, file)?);
    Ok(Step::Call { f, args, then: handled, saved })
}

/// A compression handler can set either the expanded file name or
/// the string VISIT itself. Preserve unrelated changes of visited file.
fn handled(cx: &mut Leaf<'_>, value: Value, saved: &[Value]) -> Next {
    if let [file, output, requested, previous, before @ ..] = saved {
        let name = cx.variable_or_nil("buffer-file-name")?;
        let mut stamp = before.to_vec();
        if same_name(cx, before[2], name)? || same_name(cx, *requested, name)? {
            stamp[1] = name_copy(cx, name);
        }
        // A handler can mark its own temporary write clean, even
        // after delegating it to the native writer. Restore the old
        // saved tick only if that write still owns this text. A nested
        // installation is tagged with a symbol, never a visit number.
        if cx.current_buffer()? == before[0] {
            let owner = pending(cx, *output, before[0])?
                .and_then(|(_, record)| cx.pair(record))
                .map_or(before[3], |(visit, _)| visit);
            cx.update_modification(|state| {
                if owner.integer_value() == Some(state.visit)
                    && let Some(n) = previous.integer_value().and_then(|n| u64::try_from(n).ok())
                {
                    state.save_modiff = n;
                }
            })?;
        }
        finish(cx, &stamp, *file, Value::NIL, *output)?;
    }
    Ok(Step::Done(value))
}

/// After the unlock: the write's error, else the visit's bookkeeping.
/// SAVED: the registers, then the error's condition (nil when none) and
/// its data, or the visited file's modtime.
pub(super) fn unlocked(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    use super::write_coding as w;
    let (condition, data) = (saved[w::REGISTERS], saved[w::REGISTERS + 1]);
    if condition != Value::NIL { return Err(Fault::Signal(condition, data)); }
    let (visit, visit_file) = (saved[w::VISIT], saved[w::VISIT_FILE]);
    // fileio.c:5835-5857: an auto-save into the visited file unlocks it.
    let into_visited = auto_saving(cx)?.is_some() && auto_saving_into_visited(cx)?;
    if visiting(cx, visit) {
        match finish(cx, &saved[w::BEFORE..w::REGISTERS], visit_file, data, saved[w::FILENAME])? {
            Publication::Deferred => return written(cx, Value::NIL, &[saved[w::VAL]]),
            Publication::Edited if !into_visited => {
                // A first change in the unlock saw a modified buffer.
                // Its edit still needs a lock after that unlock returns.
                let saved = vec![saved[w::APPEND], visit, visit_file, saved[w::VAL]];
                return Ok(Step::Call { f: cx.intern("lock-buffer"), args: vec![], then: relocked, saved });
            }
            Publication::Done | Publication::Edited => {}
        }
    } else if visit != Value::NIL && into_visited {
        cx.set_buffer_modified(Value::NIL, true)?;
    }
    if visit != Value::NIL && into_visited {
        return Ok(Step::Call { f: cx.intern("unlock-file"), args: vec![saved[w::LOCKNAME]], then: written, saved: vec![saved[w::VAL]] });
    }
    report_written(cx, saved[w::APPEND], visit, visit_file, saved[w::VAL])
}

fn relocked(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    report_written(cx, saved[0], saved[1], saved[2], saved[3])
}

/// fileio.c:5859: an interactive write that is neither quiet (a VISIT
/// other than nil, t or a string) nor an auto-save names the file it
/// wrote, as `message` does.
fn report_written(cx: &mut Leaf<'_>, append: Value, visit: Value, visit_file: Value, coding: Value) -> Next {
    let quietly = visit != Value::NIL && visit != Value::TRUE && !cx.is_string(visit);
    if quietly || auto_saving(cx)?.is_some() || cx.variable_or_nil("noninteractive")? != Value::NIL {
        return written(cx, Value::NIL, &[coding]);
    }
    let format = if numeric_append(cx, append) { "Updated %s" }
        else if append != Value::NIL { "Added to %s" } else { "Wrote %s" };
    let format = cx.string(format);
    Ok(Step::Call { f: cx.intern("message"), args: vec![format, visit_file], then: written, saved: vec![coding] })
}

/// The caller uses the coding of this write. A callback in the unlock
/// or the message may have waited while a peer reported another one.
fn written(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    if cx.variable_or_nil("last-coding-system-used")? != saved[0] {
        let name = cx.intern("last-coding-system-used");
        cx.store_variable(name, saved[0])?;
    }
    Ok(Step::Done(Value::NIL))
}

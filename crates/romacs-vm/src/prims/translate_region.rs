//! GNU editfns.c translate-region-internal. `modify_text` prepares the
//! entire region, even for an empty or identity translation. Each edit
//! signals after-change separately. Only `replace_range` prepares again.
use super::{Fault, Leaf, Next, Step, Value};
use super::change::{self, Entered, Resume, position};
use crate::prim::leaf::Translation;

defsubr! { name = "translate-region-internal", gnu = "editfns.c:2509", effect = Global,
fn translate_region_internal(cx, start: Value, end: Value, table: Value) -> Next {
    let (pos, end) = cx.validate_region(start, end)?;
    cx.check_translation_table(table)?;
    let prepared = cx.prepare_change(pos, end)?;
    let caller = [Value::expect_fixnum(pos), Value::expect_fixnum(end), table];
    let overlays = match change::before(cx, pos, end, None, &prepared, Resume::TranslateStart, &caller)? {
        Entered::Called(step) => return Ok(step),
        Entered::Done(_, overlays) => overlays,
    };
    if !prepared.keeps_undo() && !prepared.runs_before() && !prepared.after
        && !cx.after_change_deferred()? && !cx.after_changes_pending()? {
        cx.modify_text(pos, end)?;
        return cx.quittable(|cx| cx.translate_bulk(pos, end, table)).map(Step::Done);
    }
    begin_translation(cx, pos, end, table, overlays)
}}

pub(super) fn start_translation(cx: &mut Leaf<'_>, _: Value, resumed: &[Value]) -> Next {
    begin_translation(cx, position(resumed[2])?, position(resumed[3])?, resumed[4], resumed[1])
}

fn begin_translation(cx: &mut Leaf<'_>, pos: i64, end: i64, table: Value, overlays: Value) -> Next {
    cx.modify_text(pos, end)?;
    cx.quittable(|cx| cx.check_translation_size(pos, end, table))?;
    translate(cx, Progress { pos, end, table, changed: 0, overlays })
}

/// The scan survives Lisp only in traced registers. POS and END are
/// character positions in the edited text. OVERLAYS are the hooks found
/// by the most recent `prepare_to_modify_buffer`.
struct Progress {
    pos: i64,
    end: i64,
    table: Value,
    changed: i64,
    overlays: Value,
}

impl Progress {
    fn registers(&self) -> [Value; 5] {
        [Value::expect_fixnum(self.pos), Value::expect_fixnum(self.end), self.table,
         Value::expect_fixnum(self.changed), self.overlays]
    }

    fn resume(saved: &[Value]) -> Result<Self, Fault> {
        Ok(Self {
            pos: position(saved[0])?, end: position(saved[1])?, table: saved[2],
            changed: position(saved[3])?, overlays: saved[4],
        })
    }

    fn after(&mut self, cx: &mut Leaf<'_>, from: i64, old: i64, new: i64) -> Result<Option<Step>, Fault> {
        self.pos += new;
        self.end += new - old;
        self.changed += new;
        match change::after(cx, from, from + new, old, Value::NIL, Value::NIL, self.overlays,
                            Resume::TranslateNext, &self.registers())? {
            Entered::Called(step) => Ok(Some(step)),
            Entered::Done(..) => Ok(None),
        }
    }

    fn replace(&mut self, cx: &mut Leaf<'_>, from: i64, old: i64, text: Value, overlays: Value)
        -> Result<Option<Step>, Fault> {
        self.overlays = overlays;
        let Some((beg, end, inserted)) = cx.replace_change(from, from + old, text)? else {
            self.end -= old;
            return Ok(None);
        };
        self.after(cx, beg, end - beg, inserted)
    }
}

fn translate(cx: &mut Leaf<'_>, mut scan: Progress) -> Next {
    loop {
        let edit = cx.quittable(|cx| cx.next_translation(scan.pos, scan.end, scan.table))?;
        let step = match edit {
            None => return Ok(Step::Done(Value::expect_fixnum(scan.changed))),
            Some(Translation::Overwritten(at)) => {
                scan.pos = at;
                scan.after(cx, at, 1, 1)?
            }
            Some(Translation::Replace { at, old, text }) => {
                scan.pos = at;
                let prepared = cx.prepare_change(at, at + old)?;
                let [pos, end, table, changed, _] = scan.registers();
                let caller = [pos, end, table, changed, Value::NIL, Value::expect_fixnum(old), text];
                match change::before(cx, at, at + old, Some(at), &prepared, Resume::TranslateReplace, &caller)? {
                    Entered::Called(step) => return Ok(step),
                    Entered::Done(_, overlays) => scan.replace(cx, at, old, text, overlays)?,
                }
            }
        };
        if let Some(step) = step { return Ok(step); }
    }
}

pub(super) fn next_translation(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    translate(cx, Progress::resume(saved)?)
}

pub(super) fn replace_translation(cx: &mut Leaf<'_>, _: Value, resumed: &[Value]) -> Next {
    let mut scan = Progress::resume(&resumed[2..])?;
    match scan.replace(cx, position(resumed[0])?, position(resumed[7])?, resumed[8], resumed[1])? {
        Some(step) => Ok(step),
        None => translate(cx, scan),
    }
}

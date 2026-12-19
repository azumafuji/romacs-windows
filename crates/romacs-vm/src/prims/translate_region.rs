//! GNU editfns.c translate-region-internal. `modify_text` prepares the
//! entire region, even for an empty or identity translation. Each edit
//! signals after-change separately. Only `replace_range` prepares again.
use super::{Fault, Leaf, Next, Step, Value};
use super::change::{self, Entered, Resume, position};
use crate::prim::leaf::{Translation, TranslationTable};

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
    // Lisp can mutate the table. Both the index and its walk budget expire
    // when we return a call, even if the hook leaves the string untouched.
    let mut lookup = TranslationTable::Live(scan.table);
    let mut walked = 0;
    loop {
        let edit = cx.quittable(|cx| cx.next_translation(scan.pos, scan.end, &mut lookup, &mut walked))?;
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

#[cfg(test)]
mod tests {
    use crate::{Vm, data::Object};

    #[test]
    fn undo_translation_bounds_multibyte_table_walks_across_edits() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        // Three distant indices evict one another from the string's two cursors.
        let result = vm.eval_source_raw(r"
            (setq table (make-string 16384 ?λ))
            (let ((n 64))
              (while (> n 0)
                (insert (string 4096 8192 12288))
                (setq n (1- n))))
            (setq buffer-undo-list nil)
            (and (= 192 (translate-region-internal 1 (point-max) table))
                 (string= (buffer-string) (make-string 192 ?λ))
                 table)")?;
        let (Object::String(s) | Object::RawString(s)) = vm.object(result)? else { panic!("table") };
        assert!(s.scanned.get() <= 2 * s.len(), "{} cursor steps", s.scanned.get());
        Ok(())
    }

    #[test]
    fn translation_bounds_identity_walks_before_and_after_a_hook() -> crate::Result<()> {
        for (first, changes, indices, limit) in [
            (4096, 0, "4096 8192 12288", 2 * 16384),
            (4097, 1, "4096 8192 12288", 2 * 16384),
            // Two stable cursors walk only once to their respective quarters.
            (4096, 0, "4096 12288", 8192),
        ] {
            let mut vm = Vm::new();
            vm.install_lisp_prelude()?;
            let result = vm.eval_source_raw(&format!(r"
                (setq table (concat (make-string 8192 4096) (make-string 4096 8192)
                                    (make-string 4096 12288)))
                (insert (string {first}))
                (let ((n 64))
                  (while (> n 0)
                    (insert (string {indices}))
                    (setq n (1- n))))
                (let* ((expected (concat (string 4096) (buffer-substring 2 (point-max))))
                       (calls 0)
                       (after-change-functions
                        (list (lambda (_beg _end _old) (setq calls (1+ calls))))))
                  (and (= {changes} (translate-region-internal 1 (point-max) table))
                       (= {changes} calls)
                       (string= (buffer-string) expected)
                       table))"))?;
            let (Object::String(s) | Object::RawString(s)) = vm.object(result)? else { panic!("table") };
            assert!(s.scanned.get() <= limit, "{} cursor steps", s.scanned.get());
        }
        Ok(())
    }

    #[test]
    fn translation_does_not_reindex_after_each_hook() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        let result = vm.eval_source_raw(r#"
            (setq table (make-string 65536 ?λ))
            (let ((n 64))
              (while (> n 0) (insert "λa") (setq n (1- n))))
            (let ((after-change-functions (list (lambda (_beg _end _old) nil))))
              (and (= 64 (translate-region-internal 1 (point-max) table))
                   (string= (buffer-string) (make-string 128 ?λ))
                   table))"#)?;
        let (Object::String(s) | Object::RawString(s)) = vm.object(result)? else { panic!("table") };
        assert!(s.scanned.get() < s.len(), "{} cursor steps", s.scanned.get());
        Ok(())
    }

    #[test]
    fn translation_rereads_multibyte_table_after_change_hook() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        let result = vm.eval_source(r#"
            (insert "λλλμμμ")
            (setq table (make-string 1024 ?λ))
            (let ((after-change-functions
                   (list (lambda (_beg _end _old) (aset table ?μ ?ν)))))
              (and (= 3 (translate-region-internal 1 (point-max) table))
                   (string= (buffer-string) "λλλλνν")))"#)?;
        assert!(result.is_t());
        Ok(())
    }
}

//! GNU indent.c columns and insert-char. Insertion and deletion are ordinary
//! T2 calls of `insert-and-inherit' and `delete-region', so modification
//! hooks, undo and markers behave as for any insertion.
use super::{Fault, Leaf, Next, Step, Value, checked_fixnum};

fn fixnum(value: Value) -> std::result::Result<i64, Fault> {
    value.integer_value().ok_or_else(|| Fault::Wrong("fixnump", value))
}

defsubr! { name = "insert-char", gnu = "editfns.c:1444", effect = Global,
fn insert_char(cx, character: Value; optional count: Value, inherit: Value) -> Next {
    let c = super::str::character(character)?;
    let mut unit = [0; 5];
    let width = crate::lstring::char_string(c, &mut unit);
    insert_copies(cx, &unit[..width], true, count, inherit)
}}

/// COUNT (nil: 1) copies of UNIT, text of MULTIBYTE, inserted as
/// insert-char does: GNU fills a 4000-byte buffer, each full one a change
/// of its own.
fn insert_copies(cx: &mut Leaf<'_>, unit: &[u8], multibyte: bool, count: Value, inherit: Value) -> Next {
    let count = if count == Value::NIL { 1 } else { fixnum(count)? };
    if count <= 0 { return Ok(Step::Done(Value::NIL)); }
    let per_chunk = 4000 / unit.len();
    let memory_full = || Fault::Error(crate::gc::MEMORY_FULL.into());
    let total = usize::try_from(count).map_err(|_| memory_full())?;
    let full = (total - 1) / per_chunk;
    let mut args = Vec::new();
    args.try_reserve_exact(full + 1).map_err(|_| memory_full())?;
    if full > 0 {
        let chunk = cx.make_string(unit.repeat(per_chunk), multibyte);
        args.resize(full, chunk);
    }
    args.push(cx.make_string(unit.repeat(total - full * per_chunk), multibyte));
    let f = cx.intern(if inherit == Value::NIL { "insert" } else { "insert-and-inherit" });
    Ok(Step::Call { f, args, then: super::RETURN_NIL, saved: vec![] })
}

defsubr! { name = "current-indentation", gnu = "indent.c:997", effect = Reads,
fn current_indentation(cx) {
    cx.quittable(Leaf::current_indentation)
}}

// Findent_to: tabs up to the last stop when indent-tabs-mode, then spaces.
fn indent_to_steps(cx: &mut Leaf<'_>, column: i64, minimum: i64) -> Next {
    let from = fixnum(cx.native_current_column()?)?;
    let goal = (from + minimum).max(column);
    let result = checked_fixnum(goal)?;
    if from == goal { return Ok(Step::Done(result)); }
    let tabs_mode = cx.intern("indent-tabs-mode");
    let tab = crate::coordinates::text_count(cx.tab_width()?);
    let tabs = if cx.variable_value(tabs_mode)?.is_some_and(|v| v != Value::NIL) {
        goal / tab - from / tab
    } else { 0 };
    let spaces = checked_fixnum(if tabs == 0 { goal - from } else { goal % tab })?;
    if tabs == 0 { return INDENT_SPACES(cx, Value::NIL, &[result, spaces]); }
    let args = vec![Value::expect_fixnum(b'\t'), checked_fixnum(tabs)?, Value::TRUE];
    Ok(Step::Call { f: cx.intern("insert-char"), args, then: INDENT_SPACES, saved: vec![result, spaces] })
}

const INDENT_SPACES: super::Then = |cx, _, saved| {
    let args = vec![Value::expect_fixnum(b' '), saved[1], Value::TRUE];
    Ok(Step::Call { f: cx.intern("insert-char"), args, then: super::RETURN_SAVED, saved: vec![saved[0]] })
};

defsubr! { name = "indent-to", gnu = "indent.c:947", effect = Global,
fn indent_to(cx, column: Value; optional minimum: Value) -> Next {
    let column = fixnum(column)?;
    let minimum = if minimum == Value::NIL { 0 } else { fixnum(minimum)? };
    indent_to_steps(cx, column, minimum)
}}

// Fmove_to_column. With FORCE, a tab that overshoots GOAL becomes spaces
// up to GOAL followed by indentation to the tab's old end, and with FORCE t
// a short line is indented out to GOAL.
defsubr! { name = "move-to-column", gnu = "indent.c:1112", effect = Global,
fn move_to_column(cx, column: Value; optional force: Value) -> Next {
    let goal = column.index_value().ok_or_else(|| Fault::Wrong("wholenump", column))?;
    let scan = cx.quittable(|cx| cx.scan_to_column(goal))?;
    let (prev_pos, prev_column, prev_char) = scan.prev;
    if force != Value::NIL && scan.column > goal && prev_char == Some('\t') && prev_column < goal && prev_pos < scan.pos {
        // Spaces before the tab first, so a marker after the tab moves.
        cx.goto_char_position(prev_pos)?;
        let args = vec![Value::expect_fixnum(b' '), checked_fixnum(goal - prev_column)?, Value::TRUE];
        let saved = vec![column, checked_fixnum(scan.column)?];
        return Ok(Step::Call { f: cx.intern("insert-char"), args, then: split_tab_delete, saved });
    }
    if scan.column < goal && force == Value::TRUE {
        return indent_to_steps(cx, fixnum(column)?, 0);
    }
    Ok(Step::Done(checked_fixnum(scan.column)?))
}}

fn split_tab_delete(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let point = cx.point()?;
    let args = vec![checked_fixnum(point)?, checked_fixnum(point + 1)?];
    let saved = vec![saved[0], saved[1], args[0]];
    Ok(Step::Call { f: cx.intern("delete-region"), args, then: SPLIT_TAB_INDENT, saved })
}

const SPLIT_TAB_INDENT: super::Then = |cx, _, saved| {
    let indent = cx.intern("indent-to");
    Ok(Step::Call { f: indent, args: vec![saved[1]], then: split_tab_return, saved: vec![saved[0], saved[2]] })
};

fn split_tab_return(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    cx.goto_char_position(fixnum(saved[1])?)?;
    Ok(Step::Done(saved[0]))
}

// line_number_display_width: the selected window's line numbers, as its
// display iterator would produce them from the window start.
defsubr! { name = "line-number-display-width", gnu = "indent.c:2150", effect = Reads,
fn line_number_display_width(cx; optional pixelwise: Value) {
    cx.line_number_display_width(pixelwise)
}}

// editfns.c:1521: BYTE as a character (its raw-byte character in a
// multibyte buffer), inserted by insert-char.
defsubr! { name = "insert-byte", gnu = "editfns.c:1521", effect = Global,
fn insert_byte(cx, byte: Value, count: Value; optional inherit: Value) -> Next {
    let Ok(b) = u8::try_from(fixnum(byte)?) else {
        let data = cx.list(&[byte, Value::expect_fixnum(0), Value::expect_fixnum(u8::MAX)]);
        return Err(Fault::Signal(cx.intern("args-out-of-range"), data));
    };
    if !cx.buffer_multibyte()? {
        // insert-char's character B stored in unibyte text is the byte B.
        return insert_copies(cx, &[b], false, count, inherit);
    }
    let c = if b >= 128 { u32::from(b) + crate::lstring::BYTE8_OFFSET } else { u32::from(b) };
    let insert = crate::prim::subr_named("insert-char").expect("insert-char subr");
    Ok(Step::Call { f: insert, args: vec![Value::expect_fixnum(c), count, inherit], then: super::RETURN_NIL, saved: vec![] })
}}

#[cfg(test)]
mod tests {
    #[test]
    fn splitting_a_tab_keeps_point_and_moves_the_marker() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        vm.set_collection_floor(1);
        let result = vm.eval_source_raw(r#"(with-temp-buffer
            (setq tab-width 8 indent-tabs-mode nil)
            (insert "\tX") (goto-char 1)
            (let ((m (copy-marker 2)))
              (list (move-to-column 3 t) (point) (marker-position m)
                    (buffer-string) (move-to-column 12 t) (point))))"#)?;
        assert_eq!(vm.display(result)?, r#"(3 4 4 "        X" 12 13)"#);
        Ok(())
    }

    #[test]
    fn indent_uses_the_same_tab_width_as_current_column() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        for (width, length) in [(4, 4), (0, 3)] {
            let result = vm.eval_source_raw(&format!("(with-temp-buffer
                (setq tab-width {width} indent-tabs-mode t)
                (list (indent-to 10) (buffer-size) (current-column)))"))?;
            assert_eq!(vm.display(result)?, format!("(10 {length} 10)"));
        }
        Ok(())
    }

    #[test]
    fn insert_byte_across_chunks_keeps_the_byte_and_range_fault() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw("(with-temp-buffer
            (set-buffer-multibyte nil)
            (insert-byte 255 4001)
            (list (buffer-size) (char-after 1) (char-before (point-max))
                  (condition-case e (insert-byte -1 1) (error e))))")?;
        assert_eq!(vm.display(result)?, "(4001 255 255 (args-out-of-range -1 0 255))");
        Ok(())
    }

    #[test]
    fn current_indentation_streams_multibyte_categories_and_narrowing() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw(r#"(let ((tb (make-category-table)))
            (define-category ?\s "space" tb)
            (modify-category-entry ?\u3000 ?\s tb)
            (modify-category-entry ?a ?\s tb)
            (modify-category-entry #x3fffa0 ?\s tb)
            (with-temp-buffer
              (set-category-table tb)
              (setq tab-width 4)
              (insert " \t\u3000" (char-to-string #x3fffa0) "a\n"
                      "  \u3000" (make-string 50000 ?x) "\n"
                      (make-string 40000 ?\s) "z")
              (let ((line1 (progn (goto-char 1) (current-indentation)))
                    (line2-bol (progn (goto-char 7) (current-indentation)))
                    (line2-eol (progn (goto-char 50009) (current-indentation)))
                    (line3-multi-chunk (progn (goto-char (point-max)) (current-indentation)))
                    (narrow-mid (save-restriction (narrow-to-region 8 50009) (goto-char (point-max)) (current-indentation)))
                    (narrow-end (save-restriction (narrow-to-region 7 9) (goto-char 7) (current-indentation))))
                (list line1 line2-bol line2-eol line3-multi-chunk narrow-mid narrow-end))))"#)?;
        assert_eq!(vm.display(result)?, "(6 3 3 40000 2 2)");
        Ok(())
    }

    #[test]
    fn current_indentation_streams_unibyte_nbsp_and_ignores_categories() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw(r#"(let ((tb (make-category-table)))
            (define-category ?\s "space" tb)
            (modify-category-entry #xa1 ?\s tb)
            (with-temp-buffer
              (set-buffer-multibyte nil)
              (set-category-table tb)
              (setq tab-width 4)
              (insert-byte ?\s 1)
              (insert-byte ?\t 1)
              (insert-byte #xa0 2)
              (insert-byte #xa1 1)
              (insert (make-string 50000 ?x) "\n")
              (insert-byte ?\s 40000)
              (insert "z")
              (let ((bol (progn (goto-char 1) (current-indentation)))
                    (eol (progn (goto-char 50005) (current-indentation)))
                    (narrow (save-restriction (narrow-to-region 3 5) (goto-char 3) (current-indentation)))
                    (multi-chunk (progn (goto-char (point-max)) (current-indentation))))
                (list bol eol narrow multi-chunk))))"#)?;
        assert_eq!(vm.display(result)?, "(6 6 2 40000)");
        Ok(())
    }
}

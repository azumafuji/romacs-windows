//! Non-collecting word motion through the ordinary current syntax table.
//!
//! Scope: syntax word runs, including Unicode and syntax text properties,
//! constrained to point's field as syntax.c `Fforward_word` constrains them.
//! GNU words-include-escapes and script/category transitions are not
//! implemented here. A find-word-boundary-function-table with entries takes
//! `forward-word` and the case commands to lisp/vm/word-motion.el's scan.
//! The regex default boundary lookup is also a no-op, not a script provider.
use super::{Fault, Leaf, Value, data};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::text_access::TextRef;
use romacs_regex::SyntaxClass;

impl Leaf<'_> {
    pub fn move_words(&mut self, count: Value) -> super::super::Out {
        let count = if count == Value::NIL {
            1
        } else {
            count.integer_value().ok_or_else(|| Fault::Wrong("fixnump", count))?
        };
        if count == 0 {
            return Ok(Value::TRUE);
        }
        let origin = Value::integer(self.point()?).map_err(Fault::Error)?;
        let (reached, complete) = self.scan_words(count)?;
        self.goto_char_position(reached)?;
        // Avoid jumping out of an input field.
        let reached = Value::integer(reached).map_err(Fault::Error)?;
        let kept = self.constrain_to_field(reached, origin, Value::NIL, Value::NIL, Value::NIL)?;
        if kept != reached {
            self.goto_char_position(kept.integer_value().expect("a position"))?;
        }
        Ok(if complete && kept == reached { Value::TRUE } else { Value::NIL })
    }

    /// Whether `find-word-boundary-function-table` has any entry.
    pub(crate) fn word_boundary_functions(&mut self) -> std::result::Result<bool, Fault> {
        let name = self.intern("find-word-boundary-function-table");
        let table = self.variable_value(name)?.unwrap_or(Value::NIL);
        Ok(matches!(self.vm.object(table), Ok(data::Object::CharTable(table)) if !table.is_empty()))
    }

    /// syntax.c `scan_words` from point: the position COUNT words away
    /// (back for a negative COUNT), and whether all COUNT were crossed;
    /// where an edge of the accessible text comes first, that edge's
    /// position with false. Point does not move.
    pub(crate) fn scan_words(&mut self, count: i64) -> std::result::Result<(i64, bool), Fault> {
        if count == 0 { return Ok((self.point()?, true)); }
        let mut remaining = count.unsigned_abs();
        let mut in_word = false;
        let (index, point, _) = self.scan_classes(count > 0, None, |class| {
            let word = class == SyntaxClass::Word;
            if word && !in_word { remaining -= 1; }
            in_word = word;
            word || remaining > 0
        })?;
        let position = self.vm.text_at(index).and_then(|text| text.position(point)).map_err(Fault::Error)?;
        Ok((position, remaining == 0))
    }

    /// syntax.c `skip_syntaxes`: move point across characters whose syntax
    /// class is (or with a leading ^ is not) named in SYNTAX, up to LIMIT.
    pub fn skip_syntax(&mut self, syntax: Value, limit: Value, forward: bool) -> super::super::Out {
        let spec = self.string_ref(syntax).ok_or_else(|| Fault::Wrong("stringp", syntax))?;
        let named = syntax_mask(spec);
        let limit = if limit == Value::NIL { None } else { Some(self.fixnum_or_marker(limit)?) };
        let (index, point, moved) = self.scan_classes(forward, limit, |class| named & (1 << class as u32) != 0)?;
        self.vm.put_point(index, point)?;
        Value::integer(moved).map_err(Fault::Error)
    }

    /// Scan from point while TAKE accepts the next class. The store cursor
    /// delivers both code and width, including raw octets in either direction.
    /// The syntax reader takes byte positions relative to the accessible start.
    fn scan_classes(&mut self, forward: bool, limit: Option<i64>, mut take: impl FnMut(SyntaxClass) -> bool)
        -> Result<(usize, ByteOffset, i64), Fault> {
        let source = self.vm.word_motion_syntax()?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let range = text.accessible();
        let bound = match limit {
            Some(pos) => text.byte_of_char(CharOffset::clipped(pos, text.len_chars()))
                .map_err(Fault::Error)?.clamp(range.start, range.end),
            None => if forward { range.end } else { range.start },
        };
        let mut at = text.point().0;
        let mut moved = 0;
        let past = |at| if forward { at >= bound.0 } else { at <= bound.0 };
        while !past(at) {
            {
                let text = self.vm.text_at(index).map_err(Fault::Error)?;
                let syntax = crate::regexp::VmSyntax::new(self.vm, source);
                let mut cached;
                let mut local;
                let cursor = match text {
                    TextRef::Multibyte(buffer) => { cached = buffer.body().cursor_mut(); &mut *cached }
                    TextRef::Unibyte(_) => { local = romacs_store::ReadCursor::default(); &mut local }
                };
                let store = text.store_text();
                for _ in 0..super::quit_poll::POLL_STEPS {
                    if past(at) { break; }
                    let next = if forward { cursor.char_at_byte(store, at) } else { cursor.char_before_byte(store, at) };
                    let (code, width) = next.ok_or_else(|| Fault::Error("index out of range".into()))?;
                    let start = if forward { at } else { at - width };
                    if !take(syntax.code_syntax_at(code, start - range.start.0)) {
                        return Ok((index, ByteOffset(at), moved));
                    }
                    at = if forward { at + width } else { start };
                    moved += if forward { 1 } else { -1 };
                }
            }
            // Drop both readers before a poll. A quit leaves point unchanged.
            if !past(at) { self.quittable(Self::native_poll)?; }
        }
        Ok((index, ByteOffset(at), moved))
    }
}

/// A multibyte syntax spec is made unibyte first (`string_make_unibyte`).
fn syntax_mask(spec: crate::lstring::StrView<'_>) -> u32 {
    let mut bytes = spec.chars().map(crate::lstring::low_byte).peekable();
    let negate = bytes.next_if_eq(&b'^').is_some();
    let named = bytes.filter_map(syntax_spec_code).fold(0, |mask, class| mask | (1 << class));
    if negate { !named } else { named }
}

/// syntax.c `syntax_spec_code`: a designator's class, if it names one.
fn syntax_spec_code(c: u8) -> Option<u32> {
    Some(match c {
        b' ' | b'-' => 0, b'.' => 1, b'w' => 2, b'_' => 3, b'(' => 4, b')' => 5,
        b'\'' => 6, b'"' => 7, b'$' => 8, b'\\' => 9, b'/' => 10, b'<' => 11,
        b'>' => 12, b'@' => 13, b'!' => 14, b'|' => 15, _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{Leaf, Value};

    #[test]
    fn word_motion_and_syntax_limits_work_in_both_directions() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw(r#"(with-temp-buffer
            (insert "α ab cd ef !")
            (narrow-to-region 2 11)
            (goto-char 2)
            (list (forward-word 2) (point)
                  (skip-syntax-backward "w" (copy-marker 7)) (point)
                  (skip-syntax-backward "w") (point)
                  (skip-syntax-backward "^w") (point)
                  (forward-word -1) (point)
                  (forward-word 4) (point)))"#)?;
        assert_eq!(vm.display(result)?, "(t 8 -1 7 -1 6 -1 5 t 3 nil 11)");
        Ok(())
    }

    #[test]
    fn word_motion_takes_raw_octets_and_syntax_properties() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw(r#"(with-temp-buffer
            (set-buffer-multibyte nil)
            (insert-byte 255 3)
            (setq parse-sexp-lookup-properties t)
            (put-text-property 1 4 'syntax-table '(2))
            (goto-char 1)
            (list (skip-syntax-forward "w") (point)
                  (forward-word -1) (point)))"#)?;
        assert_eq!(vm.display(result)?, "(3 4 t 1)");
        Ok(())
    }

    #[test]
    fn word_motion_rechecks_cached_gaps_after_syntax_property_edits() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        // The property outside the narrowing keeps the syntax reader active
        // while the first scans cache the absence of a property on '·'.
        let result = vm.eval_source_raw(r#"(with-temp-buffer
            (insert "éa·bé")
            (let ((parse-sexp-lookup-properties t)
                  (word (string-to-syntax "w"))
                  (scan (lambda ()
                          (list (forward-word) (point)
                                (forward-word) (point)
                                (forward-word -1) (point)
                                (forward-word -1) (point)))))
              (put-text-property 1 2 'syntax-table word)
              (narrow-to-region 2 5)
              (goto-char (point-min))
              (list (funcall scan)
                    (progn (put-text-property 3 4 'syntax-table word)
                           (funcall scan))
                    (let ((parse-sexp-lookup-properties nil)) (funcall scan))
                    (progn (remove-text-properties 3 4 '(syntax-table nil))
                           (funcall scan)))))"#)?;
        let split = "(t 3 t 5 t 4 t 2)";
        let joined = "(t 5 nil 5 t 2 nil 2)";
        assert_eq!(vm.display(result)?, format!("({split} {joined} {split} {split})"));
        Ok(())
    }

    #[test]
    fn word_motion_quits_before_committing_point() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        vm.eval_source_raw("(progn (insert (make-string 20000 97)) (goto-char 1))")?;
        let signal = std::sync::Arc::new(crate::QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        assert!(signal.interrupt());
        let mut leaf = Leaf::new(&mut vm);
        assert!(leaf.move_words(Value::NIL).is_err());
        assert!(!signal.due());
        assert!(matches!(leaf.point(), Ok(1)));
        Ok(())
    }
}

//! editfns.c `Fsubst_char_in_region`: same-width characters rewritten in
//! place inside `modify_text`'s bracket (`prims/subst_char.rs`), each recorded
//! as `record_change` does unless NOUNDO.
use super::casing::{char_offset, char_offsets};
use super::charset::character;
use super::{Fault, Leaf, Value};
use crate::coordinates::CharOffset;

impl Leaf<'_> {
    /// `validate_region` and the characters' checks, then the character
    /// positions of START..END holding FROM, and END.
    pub fn subst_char_hits(&mut self, start: Value, end: Value, from: Value, to: Value) -> std::result::Result<(Vec<i64>, i64), Fault> {
        let (lo, hi) = self.validate_region(start, end)?;
        let (from_c, to_c) = (character(from)?, character(to)?);
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let multibyte = self.vm.text_at(index).map_err(Fault::Error)?.multibyte();
        if multibyte && crate::lstring::char_string(from_c, &mut [0; 5]) != crate::lstring::char_string(to_c, &mut [0; 5]) {
            return Err(Fault::Error("Characters in \u{2018}subst-char-in-region\u{2019} have different byte-lengths".into()));
        }
        let span = char_offsets(lo, hi)?;
        // A unibyte buffer compares bytes: FROMCHAR's low octet, as GNU's
        // `fromstr[0] = fromc'.
        let from_c = if multibyte { from_c } else { from_c & 0xff };
        let chunk = if multibyte { super::quit_poll::POLL_STEPS as usize } else { 1 << 16 };
        Ok((self.find_subst_hits(index, span, from_c, chunk)?, hi))
    }

    /// A quit during this scan leaves the buffer untouched.
    fn find_subst_hits(&mut self, index: usize, span: std::ops::Range<usize>, from: u32, chunk: usize)
                       -> std::result::Result<Vec<i64>, Fault> {
        let mut hits = Vec::new();
        for start in span.clone().step_by(chunk) {
            let part = start..span.end.min(start + chunk);
            let text = self.vm.text_at(index).map_err(Fault::Error)?;
            for at in part {
                if text.char_of_char(CharOffset(at)).map_err(Fault::Error)? == Some(from) {
                    hits.push(CharOffset(at).position());
                }
            }
            self.native_poll()?;
        }
        Ok(hits)
    }

    /// `modify_text`'s tail for a change of POS..END once its hooks ran: the
    /// first-change entry (none with NOUNDO, which turns undo off) and the
    /// modification count, which NOUNDO keeps from marking the buffer.
    pub fn modify_text_tail(&mut self, pos: i64, end: i64, noundo: bool) -> std::result::Result<(), Fault> {
        let count = char_offsets(pos, end)?.len();
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let buffer = self.current_buffer()?;
        if !noundo && !self.vm.buffer_state(buffer).map_err(Fault::Error)?.modified() {
            self.vm.record_first_change().map_err(Fault::Error)?;
        }
        let mut target = self.vm.text_at_mut(index).map_err(Fault::Error)?;
        let state = target.state_mut();
        state.record_text_change(count);
        if noundo { state.modification.keep_unmodified(); }
        Ok(())
    }

    /// The rewrite of each character at HITS (positions, ascending) to TO,
    /// recorded as a deletion and an insertion (`record_change`) unless
    /// NOUNDO: the records first, each reading the character it replaces,
    /// then one overwrite from the first hit to the last, as casing writes a
    /// region, which tree-sitter takes as one edit.
    pub fn subst_char_write(&mut self, hits: &[i64], to: Value, noundo: bool) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let (Some(&first), Some(&last)) = (hits.first(), hits.last()) else { return Ok(()) };
        let to_c = character(to)?;
        if !noundo {
            // NOPOLL: the hits' records; inside modify_text's bracket, which a
            // quit would leave without its after-change call.
            for &at in hits {
                self.vm.record_change(index, at).map_err(Fault::Error)?;
            }
        }
        let mut target = self.vm.text_at_mut(index).map_err(Fault::Error)?;
        let text = target.read();
        let multibyte = text.multibyte();
        let span = text.byte_of_char(char_offset(first)?).map_err(Fault::Error)?
            ..text.byte_of_char(CharOffset(char_offset(last)?.0 + 1)).map_err(Fault::Error)?;
        let mut bytes = text.internal_bytes(span.clone()).map_err(Fault::Error)?.into_owned();
        let mut encoded = [0; 5];
        let width = if multibyte { crate::lstring::char_string(to_c, &mut encoded) } else {
            // As for FROMCHAR above, GNU writes TOCHAR's low octet.
            encoded[0] = to_c.to_le_bytes()[0];
            1
        };
        let replacement = &encoded[..width];
        substitute_hits(&mut bytes, multibyte, hits, replacement);
        target.overwrite(span, &bytes).map_err(Fault::Error)?;
        self.vm.display_state.version += 1;
        Ok(())
    }
}

/// BYTES, the text from the first of HITS to the last, with the character
/// at each of HITS replaced by REPLACEMENT, as many bytes long.
fn substitute_hits(bytes: &mut [u8], multibyte: bool, hits: &[i64], replacement: &[u8]) {
    let Some(&first) = hits.first() else { return };
    let (mut at, mut position) = (0, first);
    // NOPOLL: the span's characters once, inside modify_text's bracket.
    for &hit in hits {
        while position < hit {
            at += if multibyte { crate::lstring::string_char(&bytes[at..]).1 } else { 1 };
            position += 1;
        }
        bytes[at..at + replacement.len()].copy_from_slice(replacement);
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn unibyte_substitution_uses_both_low_octets() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        let result = vm.eval_source("
            (set-buffer-multibyte nil)
            (insert (unibyte-string 128 97 128))
            (subst-char-in-region 4 1 384 511)
            (buffer-string)")?;
        assert_eq!(result.bytes()?, &[255, 97, 255]);
        Ok(())
    }

    #[test]
    fn validate_region_precedes_character_and_table_checks() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.install_lisp_prelude()?;
        for form in [
            "(subst-char-in-region 0 1 nil nil)",
            "(translate-region-internal 0 1 nil)",
            "(subst-char-in-region 400000000000000000000000 1 ?x ?y)",
            "(translate-region-internal 400000000000000000000000 1 nil)",
        ] {
            let check = format!("(condition-case nil {form} (args-out-of-range t))");
            assert!(vm.eval_source(&check)?.is_t(), "{form}");
        }
        Ok(())
    }
}

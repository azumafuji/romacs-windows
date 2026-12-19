//! Certify geometry with the live window's face table. No resolved
//! metrics are cached in the buffer or shared between windows.
use super::{FaceHandle, Key, PropSet, Range, Result, ViewFaces, spell_marks, store_key};

impl ViewFaces<'_> {
    fn samples(&self, range: Range<usize>) -> Result<Option<impl Iterator<Item = PropSet> + use<>>> {
        let keys = [Key::FACE, Key::FONT_LOCK_FACE].map(store_key);
        let mut left = self.until_poll.get();
        let mut interrupted = false;
        let inputs = self.vm.ui.face_inputs.borrow_mut().in_range_while(
            self.text.store().props(), range, keys, &mut || {
                if left == 0 {
                    interrupted = self.vm.native_stop_due();
                    if interrupted { return false; }
                    left = 4096;
                }
                left -= 1;
                true
            },
        );
        self.until_poll.set(left);
        if interrupted { return Err("Interrupted property query".into()); }
        Ok(inputs)
    }

    // Structural overlays can extend beyond their bounds via display strings.
    // Face-only overlays matter just where they intersect the queried line.
    fn has_overlay_in(&self, range: Range<usize>) -> bool {
        if !self.overlaid { return false; }
        let overlays = self.text.store().overlays();
        let owner = self.text.overlay_owner;
        overlays.prop_mask(owner) & crate::annotation_primitives::overlay_display_non_face_mask() != 0
            || overlays.intersects(owner, range)
    }

    /// The store proves absence or a constant face across arbitrarily
    /// many unrelated runs. When the input set is too large, inspect at
    /// most a row's worth of changes before returning to the walker.
    pub(super) fn matches_default(&self, range: Range<usize>) -> Result<bool> {
        if self.has_overlay_in(range.clone()) { return Ok(false); }
        if range.is_empty() { return Ok(true); }
        let props = self.text.store().props();
        let mask = self.aliases.iter().copied().chain([Key::FACE]).fold(0, |bits, key| {
            bits | romacs_store::props::key_bit(store_key(key))
        });
        // One mark is enough to require checking both variants of each
        // eligible text face. This never walks all the marks on a long line.
        let spell = if let Some(style) = &self.spell {
            let state = self.text.spell.borrow();
            let Some(mut marks) = spell_marks(self.text, &state, range.clone()) else { return Ok(false) };
            marks.next().map(|_| style)
        } else { None };
        if props.summary_mask() & mask == 0 && spell.is_none() { return Ok(true); }
        let faces = self.table.faces_borrow();
        let same = |text| {
            let fits = |handle: FaceHandle| faces[handle.0 as usize].lays_out_as(&faces[0]);
            fits(self.text_handle(text, None)) && spell.and_then(|s| s.over(self.vm, text))
                .is_none_or(|layer| fits(self.text_handle(text, Some(layer))))
        };
        if props.summary_mask() & mask == 0 { return Ok(same(None)); }
        if props.summary_changed_mask() & mask == 0 {
            return Ok(same(props.at(range.start).and_then(|(set, _)| self.text_face(set))));
        }
        let same = |set: &PropSet| same(self.text_face(set));
        if matches!(self.aliases.as_ref(), [] | [Key::FONT_LOCK_FACE]) {
            // The reader remembers only raw inputs. Resolve their faces
            // against this window's metrics, even when the text is unchanged.
            let samples = self.samples(range.clone())?;
            if let Some(mut sets) = samples {
                return Ok(sets.all(|set| same(&set)));
            }
        }
        let Ok(budget) = self.vm.row_columns(self.window) else { return Ok(false) };
        let mut at = range.start;
        for _ in 0..budget {
            let Some((set, run)) = props.at(at) else { return Ok(false) };
            if !same(set) { return Ok(false); }
            if run.end >= range.end { return Ok(true); }
            at = self.next_face_input(at, range.end);
            if at == range.end { return Ok(true); }
        }
        Ok(false)
    }
}

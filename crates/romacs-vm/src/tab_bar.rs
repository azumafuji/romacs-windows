//! The top-level frame's tab bar as the frame's snapshot publishes it (xdisp.c
//! `display_tab_bar`): the row `romacs--tab-bar-string` (lisp/vm/frame-host.el)
//! makes of the tab bar keymap's captions, each character in its `face`
//! property's named face over the `tab-bar` face, `tab-bar-lines` lines
//! tall. The faces it publishes are the `tab-bar` face first, then those
//! its characters use, all the frame's own. Its row is the frame's own
//! too: the Lisp that makes it runs with the frame selected, as xdisp.c
//! `update_tab_bar` selects it (`with_frame_selected`).
use crate::{Result, Value, Vm, data::Object, display::FaceTable};
use std::collections::{HashMap, hash_map::Entry};
use romacs_layout_input::{FaceHandle, FaceRun, TabBarSnapshot, TextSlice};

impl Vm {
    /// The tab bar to paint of the top-level frame whose id is FRAME, None
    /// while it shows none. A signal from the Lisp that makes its row is a
    /// display diagnostic, and the row is empty.
    pub(crate) fn tab_bar_snapshot(&mut self, frame: u64) -> Result<Option<TabBarSnapshot>> {
        let lines = self.tab_bar_lines(self.frame_of_id(frame)?);
        if lines == 0 { return Ok(None); }
        // What may allocate comes first: the row is read with nothing
        // collecting after the call that returns it.
        let table = self.frame_faces(frame)?;
        let face = self.intern("face");
        let row = self.with_frame_selected(frame, |vm| {
            // REENTRY(call_prepared_source_raw, clean): no arguments; the frame and buffer to restore are rooted, and only the returned row is read after it, by reads that do not allocate
            vm.call_prepared_source_raw("(lambda () (romacs--tab-bar-string))", &[])
        });
        let row = match row {
            Ok(row) => row,
            Err(error) => {
                self.display_diagnostic(format!("tab bar: {error}"));
                Value::NIL
            }
        };
        let text = match self.object_if(row) {
            Some(Object::String(_)) => String::from_utf8_lossy(&self.string_bytes(row)?).into_owned(),
            _ => String::new(),
        };
        let named = self.tab_bar_names(row, face, &text)?;
        let ft = self.face_table(&table);
        let (base_name, base) = ["tab-bar", "default"].into_iter()
            .find_map(|name| self.named(ft, name).map(|h| (name, h))).ok_or("tab-bar face required")?;
        let runs = named.into_iter().map(|(start, name)| {
            (start, name.and_then(|name| self.band_face(ft, &name, base_name)))
        });
        tab_row(lines * self.window_state.line, text, ft, base, runs).map(Some)
    }

    /// Each run of a named face in byte order. Property starts advance in
    /// character order, so one cursor suffices even for multibyte captions.
    fn tab_bar_names(&self, row: Value, face: Value, text: &str) -> Result<Vec<(usize, Option<String>)>> {
        if text.is_empty() { return Ok(Vec::new()); }
        let starts = self.property_run_starts(row).map_err(crate::forwarded::fault_text)?;
        let mut named = Vec::with_capacity(starts.len());
        let mut cursor = text.char_indices();
        let mut previous = 0;
        for start in starts {
            let value = self.property_textget(row, start, face).map_err(crate::forwarded::fault_text)?;
            let index = usize::try_from(start).map_err(|_| "index out of range")?;
            if index > previous { cursor.nth(index - previous - 1); }
            named.push((cursor.offset(), self.ml_face_name(value)));
            previous = index;
        }
        Ok(named)
    }
}

/// Keep the base first and copy each used face from the frame only once.
/// A caption with no named face still ends the run that precedes it.
fn tab_row(height: u32, utf8: String, table: &FaceTable, base: FaceHandle,
           runs: impl Iterator<Item = (usize, Option<FaceHandle>)>) -> Result<TabBarSnapshot> {
    let mut faces = vec![table.face(base)];
    let mut handles = HashMap::new();
    let mut face_runs = vec![];
    let mut runs = runs.peekable();
    while let Some((start, handle)) = runs.next() {
        let Some(handle) = handle else { continue };
        let end = runs.peek().map_or(utf8.len(), |next| next.0);
        let face = match handles.entry(handle.0) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let id = u32::try_from(faces.len()).map_err(|_| "too many tab bar faces")?;
                faces.push(table.face(handle));
                *entry.insert(FaceHandle(id))
            }
        };
        if start < end { face_runs.push(FaceRun { bytes: start..end, face }); }
    }
    let text = TextSlice { extends: vec![], utf8, face_runs, raw: vec![] };
    Ok(TabBarSnapshot { height, text, face: FaceHandle(0), faces })
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn caption_face_runs_start_at_multibyte_character_boundaries() {
        let mut vm = Vm::new();
        let face = vm.intern("face");
        let row = vm.eval_source_raw(r#"(let ((s (copy-sequence "αx🙂z")))
            (put-text-property 1 2 'face 'one s)
            (put-text-property 3 4 'face 'two s)
            s)"#).unwrap();
        let runs = vm.tab_bar_names(row, face, "αx🙂z").unwrap();
        assert_eq!(runs, [(0, None), (2, Some("one".into())), (3, None), (7, Some("two".into()))]);
    }
}

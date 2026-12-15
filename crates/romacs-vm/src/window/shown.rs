//! What a window made to show a buffer records in it (window.c
//! `set_window_buffer`:4356): one more `buffer-display-count` and the time in
//! `buffer-display-time`, which `clean-buffer-list` and `ibuffer` read.
use super::ROOT;
use crate::{Result, Value, Vm};

impl Vm {
    /// BUFFER is shown in a window now: its `buffer-display-count`, while an
    /// integer, counts one more showing, and `buffer-display-time` is now,
    /// outside a world build's recipe.
    pub(crate) fn note_buffer_shown(&mut self, buffer: Value) -> Result<()> {
        let index = buffer.index(0)?.checked_sub(1).ok_or("buffer required")?;
        let count = self.slot("buffer-display-count");
        let more = self.value_in_buffer(count, buffer)?.integer_value().and_then(|n| n.checked_add(1));
        if let Some(more) = more.and_then(|n| Value::integer(n).ok()) {
            self.set_per_buffer_of(index, "buffer-display-count", more);
        }
        // A world build's recipe reads no clock: its time is the build
        // host's, and GNU shows `*scratch*' afresh at each startup
        // (window.c `init_window_once_for_pdumper'), stamping its own.
        if !crate::host::in_recipe() {
            self.stamp_display_time(index)?;
        }
        Ok(())
    }

    fn stamp_display_time(&mut self, index: usize) -> Result<()> {
        let now = crate::prim::Leaf::new(self).current_time_value().map_err(crate::forwarded::fault_text)?;
        self.set_per_buffer_of(index, "buffer-display-time", now);
        Ok(())
    }

    /// The restored world's windows, every frame's and child frame's, show
    /// their buffers in this process, as GNU's startup shows `*scratch*` in
    /// the initial frame it makes afresh (window.c
    /// `init_window_once_for_pdumper`): each buffer is stamped
    /// with this process's time, which the recipe did not read; the recipe
    /// counted the showing already.
    pub(crate) fn stamp_restored_showings(&mut self) -> Result<()> {
        if self.window_root_peek(ROOT) == Value::UNBOUND { return Ok(()); }
        let mut windows = Vec::new();
        for frame in self.frame_list() {
            let root = self.frame(frame)?.root;
            self.window_leaves(root, &mut windows)?;
        }
        for window in windows {
            let buffer = self.window(window)?.buffer;
            if buffer == Value::NIL { continue; }
            let index = buffer.object_index()?;
            self.stamp_display_time(index)?;
        }
        Ok(())
    }

    /// A new window showing BUFFER, as `make_frame`'s and split-window's
    /// `set_window_buffer` show it (`note_buffer_shown`). A window made with
    /// no buffer yet (nil) records no showing.
    pub(crate) fn allocate_window_showing(&mut self, buffer: Value) -> Result<Value> {
        let window = self.allocate_window(buffer)?;
        if buffer != Value::NIL { self.note_buffer_shown(buffer)?; }
        Ok(window)
    }
}

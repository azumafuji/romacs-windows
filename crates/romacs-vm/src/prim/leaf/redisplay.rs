//! Explicit redisplay between Lisp hook calls.
use super::{Fault, Leaf, Value};
use crate::coordinates::ByteOffset;

impl Leaf<'_> {
    /// The windows argument `pre-redisplay-function` takes now, if a host
    /// lays the frame out and it has anything to do.
    pub(crate) fn pre_redisplay_call(&mut self) -> std::result::Result<Option<Value>, Fault> {
        if !self.vm.redisplays() { return Ok(None); }
        self.vm.pre_redisplay_call().map_err(Fault::Error)
    }

    /// The hooks `pre_redisplay_call` named have run.
    pub(crate) fn pre_redisplay_ran(&mut self) {
        self.vm.pre_redisplay_ran();
    }

    pub(crate) fn redisplay_windows(&mut self) -> std::result::Result<Vec<Value>, Fault> {
        if !self.vm.redisplays() { return Ok(Vec::new()); }
        self.vm.leaf_windows().map_err(Fault::Error)
    }

    pub(crate) fn redisplay_window_ready(&self, w: Value) -> bool {
        self.vm.window(w).is_ok_and(|x| x.live() && !x.mini && x.height > 0)
    }

    pub(crate) fn take_forced_start(&mut self, w: Value) -> std::result::Result<bool, Fault> {
        self.vm.take_forced_start(w).map_err(Fault::Error)
    }

    pub(crate) fn has_scroll_hook(&mut self, w: Value) -> std::result::Result<bool, Fault> {
        self.vm.has_scroll_hook(w).map_err(Fault::Error)
    }

    /// Record the end that `window-end` without UPDATE sees after a scroll.
    pub(crate) fn redisplay_point_visibility_now(&mut self, window: Value, forced: bool) -> std::result::Result<bool, Fault> {
        let scroll = self.vm.redisplay_point_visibility_now(window, forced).map_err(Fault::Error)?;
        let layout = self.vm.window_layout(window).map_err(Fault::Error)?;
        // Without a layout use the end reached by motion. A window that
        // motion cannot measure keeps its previous end.
        let walked = if layout.is_none() {
            self.window_end(window, Value::TRUE).ok().and_then(Value::index_value)
        } else {
            None
        };
        let buffer = self.vm.window(window).map_err(Fault::Error)?.buffer;
        let Ok(text) = self.vm.shown_text(buffer) else { return Ok(scroll) };
        let distance = match (layout, walked) {
            (Some(laid), _) => text.len_chars() - text.char_of_byte(ByteOffset(laid.end)).map_err(Fault::Error)?.0,
            (None, Some(end)) => (text.len_chars() + 1).saturating_sub(end),
            (None, None) => return Ok(scroll),
        };
        self.vm.window_mut(window).map_err(Fault::Error)?.viewport.distance = distance;
        if layout.is_some() { self.vm.record_end_laid(window).map_err(Fault::Error)?; }
        Ok(scroll)
    }
}

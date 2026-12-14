//! Explicit redisplay between Lisp hook calls.
use super::*;
use crate::data::Object;

impl Leaf<'_> {
    /// The windows argument `pre-redisplay-function' takes now, if a host
    /// lays the frame out and it has anything to do.
    pub(crate) fn pre_redisplay_call(&mut self) -> std::result::Result<Option<Value>, Fault> {
        if !self.vm.redisplays() { return Ok(None); }
        self.vm.pre_redisplay_call().map_err(Fault::Error)
    }

    /// The hooks `pre_redisplay_call' named have run.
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

    /// Settle start and record the end that window-end without UPDATE sees.
    pub(crate) fn redisplay_point_visibility_now(&mut self, w: Value, forced: bool) -> std::result::Result<bool, Fault> {
        let scroll = self.vm.redisplay_point_visibility_now(w, forced).map_err(Fault::Error)?;
        let laid = self.vm.window_layout(w).map_err(Fault::Error)?.map(|laid| laid.end);
        let walked = if laid.is_none() { self.window_end(w, Value::TRUE).ok().and_then(|v| v.integer_value()) } else { None };
        let buffer = self.vm.window(w).map_err(Fault::Error)?.buffer;
        let Ok(b) = self.vm.shown_text(buffer) else { return Ok(scroll) };
        let end = match (laid, walked) {
            (Some(byte), _) => b.char_of_byte(coordinates::ByteOffset(byte)).map_err(Fault::Error)?.0 as i64 + 1,
            (None, Some(end)) => end,
            (None, None) => return Ok(scroll),
        };
        let distance = (b.len_chars() as i64 + 1 - end).max(0) as usize;
        let index = w.index(0).map_err(Fault::Error)? - 1;
        if let Object::Window(x) = self.vm.objects.entry_mut(index) { x.end_distance = distance; }
        if laid.is_some() { self.vm.record_end_laid(w).map_err(Fault::Error)?; }
        Ok(scroll)
    }
}

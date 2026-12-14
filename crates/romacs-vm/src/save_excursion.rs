//! GNU editfns.c:776-840: an excursion is a left-biased point marker,
//! not a numeric position or a binding of the current-buffer slot.
use crate::{Builder, Form, Op, Primitive, Result, Value, Vm, annotations::Marker, coordinates::ByteOffset, data::Object};
use romacs_store::Bias;

impl Builder {
    /// Resolve compiler helpers in the primitive registry. Their Lisp
    /// bindings may change while BODY runs.
    fn subr_call(&mut self, name: &str, args: &[usize]) -> Result<usize> {
        let subr = crate::prim::subr_named(name).ok_or_else(|| format!("missing compiler helper {name}"))?;
        Ok(self.native_call(subr, args))
    }

    pub(super) fn save_excursion(&mut self, body: impl FnOnce(&mut Self) -> Result<usize>) -> Result<usize> {
        use Primitive::{Eq, SelectedWindow, SetWindowPoint, WindowBuffer, WindowLiveP};
        let marker = self.subr_call("romacs--save-excursion", &[])?;
        let window = self.native_call(SelectedWindow.value(), &[]);
        let shown = self.native_call(WindowBuffer.value(), &[window]);
        let original = self.subr_call("current-buffer", &[])?;
        let was_shown = self.native_call(Eq.value(), &[shown, original]);
        let protection = self.protect(body)?;
        let buffer = self.subr_call("romacs--restore-excursion", &[marker])?;
        let dead = self.emit(Op::Unless(buffer, 0));
        let not_shown = self.emit(Op::Unless(was_shown, 0));
        let live = self.native_call(WindowLiveP.value(), &[window]);
        let dead_window = self.emit(Op::Unless(live, 0));
        let selected = self.native_call(SelectedWindow.value(), &[]);
        let same = self.native_call(Eq.value(), &[window, selected]);
        let same_window = self.jump_if_true(same);
        let shown_now = self.native_call(WindowBuffer.value(), &[window]);
        let still_shown = self.native_call(Eq.value(), &[shown_now, buffer]);
        let changed = self.emit(Op::Unless(still_shown, 0));
        let restored = self.subr_call("point", &[])?;
        self.native_call(SetWindowPoint.value(), &[window, restored]);
        for (branch, reg) in [(dead, buffer), (not_shown, was_shown), (dead_window, live), (changed, still_shown)] {
            self.finish_unless(branch, reg);
        }
        self.finish_jump(same_window);
        Ok(protection.resume(self))
    }

    /// subr.el `save-match-data`: keep the match buffer rooted in a register
    /// until cleanup restores the match on every exit.
    fn save_match_data(
        &mut self, slot: usize, body: impl FnOnce(&mut Self) -> Result<usize>,
    ) -> Result<usize> {
        let buffer = self.reg();
        self.emit(Op::Global(buffer, slot));
        let saved = self.subr_call("romacs--save-match-data", &[buffer])?;
        let protection = self.protect(body)?;
        self.subr_call("romacs--restore-match-data", &[saved, buffer])?;
        Ok(protection.resume(self))
    }

    /// GNU editfns.c `Fsave_restriction` restores the restriction on every
    /// exit. Cleanup does not change the current buffer.
    pub(super) fn save_restriction(&mut self, body: impl FnOnce(&mut Self) -> Result<usize>) -> Result<usize> {
        let saved = self.subr_call("romacs--save-restriction", &[])?;
        let protection = self.protect(body)?;
        self.subr_call("romacs--restore-restriction", &[saved])?;
        Ok(protection.resume(self))
    }
}

impl Vm {
    /// Compile F when it is a `save-match-data` form the compiler makes
    /// itself (`match_save.rs`): its macro's expander is still subr.el's,
    /// which subr.el marks as its own (`romacs-native-form`). The macro stays for
    /// `macroexpand` and its callers, and one redefined is expanded.
    pub(super) fn native_save_match_data(&mut self, b: &mut Builder, f: &Form) -> Option<Result<usize>> {
        let Form::List(items) = f else { return None };
        let (Form::Sym(head), body) = items.split_first()? else { return None };
        if head != "save-match-data" { return None; }
        let slot = *self.names.get(head)?;
        let function = self.slots[slot].function;
        let key = self.intern("romacs-native-form");
        let mark = self.symbol_property(Value::reference(slot + 1, 7), key).ok()?;
        if !self.is_macro(slot) || mark != function { return None; }
        let buffer = self.names["#:vm2-match-buffer"];
        Some(b.save_match_data(buffer, |b| b.sequence(body, |b, form| self.expr(b, form))))
    }

    /// editfns.c `save_excursion_save`: a left-biased marker at point.
    pub(crate) fn save_excursion_data(&mut self) -> Result<Value> {
        let index = self.buffer_index()?;
        let buffer = self.buffer_cell();
        let anchor = self.anchor_ids.allocate(0);
        let mut text = self.text_at_mut(index)?;
        let point = text.read().point();
        text.set_marker(anchor, point.0, Bias::Left)?;
        Ok(self.allocate_object(Object::Marker(Box::new(Marker { buffer, anchor: Some(anchor), bias: Bias::Left , last_position: 0 }))))
    }

    /// editfns.c `save_excursion_restore`'s buffer and point half: unless the
    /// buffer was killed, make it current and move point to the saved
    /// position (clipped to the accessible portion, as goto-char does), then
    /// detach the marker. Returns the buffer, or nil when it was killed.
    pub(crate) fn restore_excursion_data(&mut self, data: Value) -> Result<Value> {
        let m = self.marker(data)?;
        let (marker_buf, anchor) = (m.buffer, m.anchor);
        if marker_buf == Value::NIL { return Ok(Value::NIL); }
        let logical_buf = self
            .terminal_bindings
            .logical_buffer_for_marker(data, marker_buf)
            .unwrap_or(marker_buf);
        if !self.live_buffer_value(logical_buf) {
            if let Object::Marker(target) = self.object_mut(data)? {
                target.buffer = Value::NIL;
                target.anchor = None;
            }
            return Ok(Value::NIL);
        }
        self.require_live_buffer(logical_buf)?;
        self.set_buffer_cell(logical_buf);
        let anchor = anchor.ok_or("invalid marker anchor")?;
        if self.live_buffer_value(marker_buf) {
            let mut text = self.text_mut(marker_buf)?;
            let pos = text.remove_marker(anchor).ok_or("invalid marker anchor")?;
            if marker_buf == logical_buf {
                text.set_point_clipped(ByteOffset(pos));
            } else if let Some((pt_m, begv_m, zv_m)) =
                self.terminal_bindings.dormant_indirect_markers(data, marker_buf)
            {
                let begv = self.marker_byte(self.marker(begv_m)?)?.unwrap_or(0);
                let zv = self.marker_byte(self.marker(zv_m)?)?.unwrap_or(pos);
                let clamped = pos.clamp(begv, zv);
                if let Some(pt_anchor) = self.marker(pt_m)?.anchor {
                    self.set_buffer_marker(marker_buf, pt_anchor, clamped, Bias::Left)?;
                }
            } else {
                let mut text = self.text_mut(marker_buf)?;
                text.set_point_clipped(ByteOffset(pos));
            }
        }
        if let Object::Marker(target) = self.object_mut(data)? {
            target.buffer = Value::NIL;
            target.anchor = None;
        }
        self.display_state.version += 1;
        Ok(logical_buf)
    }

    /// editfns.c `save_restriction_save`: `save_restriction_save_1`'s current
    /// buffer when it is not narrowed, else (BEG . END), a left-biased
    /// marker at BEGV and a right-biased one at ZV; then the buffer and its
    /// labeled restrictions (`prim/leaf/labeled_restrictions.rs`), as
    /// (DATA BUFFER . LABELS), unless it is neither narrowed nor labeled,
    /// when it is the buffer alone. The buffer is kept apart from the
    /// markers, which `buffer-swap-text` moves to the other buffer.
    pub(crate) fn save_restriction_data(&mut self) -> Result<Value> {
        let index = self.buffer_index()?;
        let restriction = self.saved_restriction(index)?;
        let labeled = self.labeled_restrictions(index);
        let buffer = self.buffer_cell();
        if restriction == buffer && labeled == Value::NIL { return Ok(buffer); }
        let labels = self.alloc_cons(buffer, labeled);
        Ok(self.alloc_cons(restriction, labels))
    }

    /// `save_restriction_save_1`.
    fn saved_restriction(&mut self, index: usize) -> Result<Value> {
        let buffer = self.buffer_cell();
        let text = self.text_at(index)?;
        let bounds = text.accessible();
        if bounds == (ByteOffset(0)..ByteOffset(text.len_bytes())) {
            return Ok(buffer);
        }
        let beg = self.create_buffer_marker(buffer, 0, bounds.start.0, Bias::Left)?;
        let end = self.create_buffer_marker(buffer, 0, bounds.end.0, Bias::Right)?;
        let [beg, end] = [(beg, Bias::Left), (end, Bias::Right)].map(|(anchor, bias)| {
            self.allocate_object(Object::Marker(Box::new(Marker { buffer, anchor: Some(anchor), bias, last_position: 0 })))
        });
        Ok(self.alloc_cons(beg, end))
    }

    /// editfns.c `save_restriction_restore`: the buffer's labeled
    /// restrictions as they were saved, then `save_restriction_restore_1`:
    /// widen a buffer saved unnarrowed, or restore a saved restriction and
    /// detach its markers, unless the buffer was killed. Point is clipped
    /// into the restored bounds.
    pub(crate) fn restore_restriction_data(&mut self, saved: Value) -> Result<()> {
        let (data, buffer, labeled) = match self.cons_pair(saved) {
            Ok((data, rest)) => {
                let (buffer, labeled) = self.cons_pair(rest)?;
                (data, buffer, labeled)
            }
            Err(_) => (saved, saved, Value::NIL),
        };
        if buffer != Value::NIL && self.buffer_state(buffer)?.live {
            self.set_labeled_restrictions(buffer.index(0)? - 1, labeled);
        }
        let Ok((car, cdr)) = self.cons_pair(data) else {
            if self.buffer_state(data)?.live {
                self.text_mut(data)?.widen();
                self.display_state.version += 1;
            }
            return Ok(());
        };
        let buffer = self.marker(car)?.buffer;
        if let (Some(beg), Some(end)) = (self.marker_byte(self.marker(car)?)?, self.marker_byte(self.marker(cdr)?)?) {
            let bounds = ByteOffset(beg.min(end))..ByteOffset(beg.max(end));
            self.text_mut(buffer)?.narrow(bounds)?;
            self.display_state.version += 1;
        }
        for marker in [car, cdr] { self.set_marker_object(marker, Value::NIL, Value::NIL)?; }
        Ok(())
    }
}

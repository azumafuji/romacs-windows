use super::{Fault, Kind, Leaf, Value};
use crate::prim::Out;

impl Leaf<'_> {
    /// `romacs--display-animates': t, nil, or `unknown' while the host has
    /// not chosen its adapter or none is attached (a read's wait lends it
    /// out, and redisplay there runs Lisp).
    pub(crate) fn display_animates(&mut self) -> Value {
        let animates = self.vm.with_host_input(crate::host_input::HostInput::display_animates).flatten();
        animates.map_or_else(|| self.intern("unknown"), Value::from_bool)
    }

    /// `romacs-startup-progress`: STAGE (a symbol or string), LABEL and, of
    /// STATE, its counts (:done of :of) and whether it failed (:status
    /// `failed`) told to the display, for its launch screen; and STAGE's
    /// latest state, (STAGE :label LABEL . STATE) with STAGE as a symbol,
    /// kept in `romacs-progress-state` in place of its earlier one.  t when
    /// the launch screen showed it.
    pub(crate) fn startup_progress(&mut self, stage: Value, label: Value, details: Value) -> Out {
        let text = |leaf: &mut Self, v: Value| if leaf.kind(v) == Kind::Symbol { leaf.symbol_name(v) } else { leaf.string_text(v) };
        let (shown, said) = (text(self, stage)?, if label == Value::NIL { String::new() } else { text(self, label)? });
        let count = |leaf: &mut Self, key: &str| {
            let key = leaf.intern(key);
            leaf.plist_value(details, key).integer_value().and_then(|n| u64::try_from(n).ok())
        };
        let counts = count(self, ":done").zip(count(self, ":of"));
        let status = { let key = self.intern(":status"); self.plist_value(details, key) };
        let failed = self.kind(status) == Kind::Symbol && self.symbol_name(status).is_ok_and(|name| name == "failed");
        let took = self.vm.with_window_system_host(|host| host.startup_progress(&shown, &said, counts, failed)).unwrap_or(false);
        // Kept by the stage's symbol, a string stage's too, so two equal
        // names are one stage.
        let stage = if self.kind(stage) == Kind::Symbol { stage } else { self.intern(&shown) };
        let slot = self.vm.slot("romacs-progress-state");
        let old = self.vm.var(slot);
        let mut others = Vec::new();
        let mut tail = old;
        let mut seen = std::collections::HashSet::new();
        while let Some((entry, rest)) = self.pair(tail) {
            if !seen.insert(tail.0) { return Err(Fault::Circular(old)); }
            if self.pair(entry).map(|(key, _)| key) != Some(stage) { others.push(entry); }
            tail = rest;
        }
        let key = self.intern(":label");
        let labelled = self.cons(label, details);
        let labelled = self.cons(key, labelled);
        let mut alist = Value::NIL;
        for entry in others.into_iter().rev() { alist = self.cons(entry, alist); }
        let entry = self.cons(stage, labelled);
        let cell_value = self.cons(entry, alist);
        self.vm.set_var(slot, cell_value);
        Ok(Value::from_bool(took))
    }

    /// `romacs--debug-lose-device`: t when the open display took the request.
    pub(crate) fn debug_lose_device(&mut self) -> Value {
        let lost = self.vm.with_window_system_host(crate::display_host::DisplayHost::lose_device).unwrap_or(false);
        Value::from_bool(lost)
    }

    /// One row per native output. The frame ids belong to the same
    /// observation as the geometry, even if a window has moved since.
    pub(crate) fn native_monitors(&mut self) -> Out {
        let monitors = self.vm.monitor_outputs();
        let mut rows = Value::NIL;
        for m in monitors.into_iter().rev() {
            let name = m.name.as_deref().map_or(Value::NIL, |name| self.string(name));
            let mut ids = Value::NIL;
            for id in m.frames.into_iter().rev() {
                let id = i64::try_from(id).map_err(|e| Fault::Error(e.to_string()))?;
                ids = self.cons(Value::integer(id).map_err(Fault::Error)?, ids);
            }
            let mut geometry = Value::NIL;
            for n in [i64::from(m.height), i64::from(m.width), i64::from(m.y), i64::from(m.x)] {
                geometry = self.cons(Value::integer(n).map_err(Fault::Error)?, geometry);
            }
            let row = self.list(&[name, geometry, ids]);
            rows = self.cons(row, rows);
        }
        Ok(rows)
    }

    /// (X . Y) of the pointer over the host frame, else nil.
    pub(crate) fn pointer(&mut self) -> Value {
        let Some((x, y)) = self.vm.with_host_input(crate::host_input::HostInput::pointer).flatten() else { return Value::NIL };
        self.cons(Value::expect_fixnum(x), Value::expect_fixnum(y))
    }

    /// `romacs--native-window': ACTION `query', `show' or `hide' asked of
    /// the host; t when its window shows after the request, nil when it
    /// does not or the host has no native windows.
    pub(crate) fn native_window(&mut self, action: Value) -> Out {
        let action = match self.symbol_name(action).ok().as_deref() {
            Some("query") => crate::NativeWindow::Query,
            Some("show") => crate::NativeWindow::Show,
            Some("hide") => crate::NativeWindow::Hide,
            _ => return Err(crate::prim::Fault::Error("romacs--native-window: ACTION is query, show or hide".into())),
        };
        let root = self.vm.selected_root_id();
        let shown = self.vm.with_host_input(|host| host.native_window(root, action)).flatten();
        Ok(Value::from_bool(shown == Some(true)))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn display_primitives_without_a_host_keep_progress_and_report_no_pointer() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let reply = vm.eval_source_raw(r#"(progn
            (romacs-startup-progress 'init "one" '(:done 1 :of 2))
            (romacs-startup-progress "init" "two" '(:done 2 :of 2))
            (list (romacs--display-animates) (romacs--pointer)
                  (romacs--debug-lose-device) (consp (romacs-effect-names))
                  romacs-progress-state))"#)?;
        assert_eq!(vm.display(reply)?, r#"(unknown nil nil t ((init :label "two" :done 2 :of 2)))"#);
        Ok(())
    }
}

//! `current-load-list`, the definitions of the file being read: what a
//! definition, `provide` and `require` attach to it (lisp.h `LOADHIST_ATTACH`).
use crate::{Result, Value, Vm, forwarded};

impl Vm {
    /// `LOADHIST_ATTACH` (lisp.h): cons ENTRY onto `current-load-list`, a C
    /// write that tells no watcher, so it runs no Lisp.
    pub(crate) fn attach_load_history(&mut self, entry: Value) -> Result<()> {
        let slot = self.slot("current-load-list");
        let old = self.variable_value(slot)?;
        let history = self.alloc_cons(entry, old);
        self.assign_variable(slot, history)
    }
    /// fns.c Frequire: the file's dependency is recorded even when FEATURE
    /// is present, once per file, and only while a file loads or reads.  A
    /// `require` run by a macro's expansion, as `eval-when-compile` runs it,
    /// is no dependency of the file: GNU's `.elc` does not make that call.
    pub(super) fn attach_require(&mut self, feature: Value) -> Result<()> {
        if !self.mutator.expanding.is_empty() { return Ok(()); }
        let (progress, history) = (self.slot("load-in-progress"), self.slot("current-load-list"));
        let list = self.variable_value(history)?;
        if self.variable_value(progress)? == Value::NIL && !self.load_list_ends_in_file(list) { return Ok(()); }
        let require = self.intern("require");
        if self.list_prefix(list).any(|entry| self.cons_pair_if(entry) == Some((require, feature))) {
            return Ok(());
        }
        let entry = self.alloc_cons(require, feature);
        self.attach_load_history(entry)
    }

    /// lread.c `build_load_history` for an entire file: the file's entry,
    /// `current-load-list` in definition order, replaces any older entry
    /// for the same name at the front of `load-history`.
    pub(super) fn complete_load(&mut self, history_slot: usize) -> Result<()> {
        self.loader.completed_files += 1;
        let current = self.variable_value(history_slot)?;
        let mut entry = self.list_values(current)?;
        entry.reverse();
        let Some(&file) = entry.first() else { return Ok(()) };
        let slot = self.slot("load-history");
        let history = self.variable_value(slot)?;
        let mut kept = self.list_values(history)?;
        if let Some(name) = self.source_string_if(file) {
            kept.retain(|&old| self.cons_pair_if(old).and_then(|(head, _)| self.source_string_if(head)) != Some(name));
        }
        let entry = self.list_value(&entry);
        let rest = self.list_value(&kept);
        let history = self.alloc_cons(entry, rest);
        self.assign_variable(slot, history)?;
        // lread.c:2112 stores t without notifying; the load's unbinding
        // restores the outer list.
        let fwd = self.native_forwarding(history_slot).expect("current-load-list is forwarded");
        self.set_forwarded(history_slot, fwd, Value::TRUE, forwarded::SetFlag::Set).map_err(forwarded::fault_text)
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    fn shown(vm: &mut Vm, source: &str) -> String {
        vm.eval_source(source).unwrap_or_else(|e| panic!("{source}: {e}")).display().unwrap()
    }

    /// Outside a load, `require` records its feature only in a list that
    /// ends in a file's name, as it is consed onto, rebound and replaced.
    #[test]
    fn require_outside_a_load_records_only_under_a_file() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        shown(&mut vm, "(progn (provide 'hl-a) (setq current-load-list (list 'hl-start)))");
        assert_eq!(shown(&mut vm, "(progn (require 'hl-a) (assq 'require current-load-list))"), "nil");
        assert_eq!(shown(&mut vm, "(let ((current-load-list (list \"/tmp/hl.el\"))) (require 'hl-a) (push 'x current-load-list) (require 'hl-a) current-load-list)"),
            "(x (require . hl-a) \"/tmp/hl.el\")");
        assert_eq!(shown(&mut vm, "(progn (push 'hl-y current-load-list) (require 'hl-a) (assq 'require current-load-list))"), "nil");
        assert_eq!(shown(&mut vm, "(progn (setq current-load-list (list 'hl-z \"/tmp/hl.el\")) (require 'hl-a) current-load-list)"),
            "((require . hl-a) hl-z \"/tmp/hl.el\")");
    }

    /// A `setcar` or `setcdr` into a list already asked about is seen: the
    /// list is walked again, not answered from what its end was.
    #[test]
    fn require_sees_a_load_list_changed_in_place() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        shown(&mut vm, "(provide 'hl-a)");
        assert_eq!(shown(&mut vm, "(progn (setq current-load-list (list 'hl-q)) (require 'hl-a) (setcar current-load-list \"/tmp/hl.el\") (require 'hl-a) current-load-list)"),
            "((require . hl-a) \"/tmp/hl.el\")");
        assert_eq!(shown(&mut vm, "(progn (setq current-load-list (list 'hl-r)) (require 'hl-a) (setcdr current-load-list (list \"/tmp/hl.el\")) (require 'hl-a) current-load-list)"),
            "((require . hl-a) hl-r \"/tmp/hl.el\")");
    }
}

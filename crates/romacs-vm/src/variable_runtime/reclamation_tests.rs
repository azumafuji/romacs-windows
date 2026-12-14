use crate::{Value, VariableRedirect, Vm, forwarded};

#[test]
fn unrelated_global_reads_do_not_visit_symbols_with_local_bindings() {
    let mut vm = Vm::new();
    for name in ["make-local-variable", "make-variable-buffer-local", "set-buffer", "get-buffer-create"] {
        assert_eq!(vm.eval_source_raw(&format!("(fboundp '{name})")).unwrap(), Value::TRUE, "missing {name}");
    }
    vm.eval_source_raw("(defvar redirect-global 17) (defvar redirect-local 1) (defvar redirect-auto 2)").unwrap();
    assert_eq!(vm.eval_source_raw("(let ((redirect-global 19)) redirect-global)").unwrap(), Value::integer(19).unwrap());
    assert_eq!(vm.eval_source_raw("redirect-global").unwrap(), Value::integer(17).unwrap());
    vm.eval_source_raw("(set-buffer (get-buffer-create \"redirect-A\")) (make-local-variable 'redirect-local) (setq redirect-local 5) (make-variable-buffer-local 'redirect-auto) (setq redirect-auto 6)").unwrap();
    assert_eq!(vm.eval_source_raw("(+ redirect-local 0)").unwrap(), Value::integer(5).unwrap(), "localized read");
    assert_eq!(vm.eval_source_raw("(let ((redirect-local 9)) redirect-local)").unwrap(), Value::integer(9).unwrap());
    assert_eq!(vm.eval_source_raw("redirect-local").unwrap(), Value::integer(5).unwrap());
    vm.eval_source_raw("(set-buffer (get-buffer-create \"redirect-B\"))").unwrap();
    assert_eq!(vm.eval_source_raw("redirect-local").unwrap(), Value::integer(1).unwrap(), "other buffer inherits default");
    assert_eq!(vm.eval_source_raw("(let ((redirect-local 8)) (set-buffer (get-buffer-create \"redirect-A\")) redirect-local)").unwrap(), Value::integer(5).unwrap(), "localized default binding is buffer-qualified");
    assert_eq!(vm.eval_source_raw("redirect-local").unwrap(), Value::integer(5).unwrap());
    vm.eval_source_raw("(set-buffer (get-buffer-create \"redirect-B\"))").unwrap();
    assert_eq!(vm.eval_source_raw("redirect-local").unwrap(), Value::integer(1).unwrap(), "default restored");
    assert_eq!(vm.eval_source_raw("redirect-auto").unwrap(), Value::integer(2).unwrap(), "automatic local leaves the other buffer default alone");
    vm.eval_source_raw("(set-buffer (get-buffer-create \"redirect-A\"))").unwrap();
    assert_eq!(vm.eval_source_raw("redirect-auto").unwrap(), Value::integer(6).unwrap());
    // The per-buffer table is held by the symbol's value redirect, as in
    // GNU (SYMBOL_LOCALIZED), never on its Lisp plist. The plist used to
    // hold it under a name-keyed slot Lisp could overwrite; now no plist
    // operation can reach it: symbol-plist does not show it, and
    // replacing or clearing the plist keeps both the table and the
    // set-only redirect.
    let local = vm.slot("redirect-local");
    let redirect = vm.variable_redirects[local];
    assert_eq!(redirect, Some(VariableRedirect::Localized));
    assert_eq!(vm.eval_source_raw("(symbol-plist 'redirect-local)").unwrap(), Value::NIL, "local table hidden from the plist");
    vm.eval_source_raw("(setplist 'redirect-local (list 'note 1))").unwrap();
    assert_eq!(vm.variable_value(local).unwrap(), Value::integer(5).unwrap(), "plist replacement keeps the local value");
    vm.eval_source_raw("(setplist 'redirect-local nil)").unwrap();
    assert_eq!(vm.variable_value(local).unwrap(), Value::integer(5).unwrap(), "plist clearing keeps the local value");
    assert_eq!(vm.variable_redirects[local], redirect, "clearing a plist cannot clear its redirect");
    // A plist populated before the symbol is ever a variable does not
    // make it localized, and later localization still works.
    vm.eval_source_raw("(put 'redirect-late-owner 'note 1)").unwrap();
    vm.declare_special_raw("redirect-late-owner", Value::integer(4).unwrap());
    let late = vm.slot("redirect-late-owner");
    assert_eq!(vm.variable_value(late).unwrap(), Value::integer(4).unwrap(), "a plist alone is not a local table");
    vm.eval_source_raw("(make-local-variable 'redirect-late-owner) (setq redirect-late-owner 6)").unwrap();
    assert_eq!(vm.variable_value(late).unwrap(), Value::integer(6).unwrap(), "plist populated before localization");
    assert_eq!(vm.eval_source_raw("(get 'redirect-late-owner 'note)").unwrap(), Value::integer(1).unwrap(), "localization keeps the plist");
    let global = vm.slot("redirect-global");
    let mut probes = Vec::new();
    for count in [0, 100, 2_000, 20_000] {
        for i in vm.names.len()..count { vm.slot(&format!("redirect-padding-{i}")); }
        vm.test_stats.variable_read_probes.set(0);
        for _ in 0..32 {
            assert_eq!(vm.variable_value(global).unwrap(), Value::integer(17).unwrap());
        }
        probes.push((count, vm.test_stats.variable_read_probes.get()));
    }
    eprintln!("global read symbol visits: {probes:?}");
    assert_eq!(probes.iter().map(|(_, probes)| probes).sum::<usize>(), 0, "unrelated global reads must not inspect symbols at any symbol count: {probes:?}");
}

/// `localized` answers from the slot's own redirect, and asks the
/// tracking only of a tracked variable: for every other kind of
/// redirect it answers as the redirect the tracking keeps.
#[test]
fn localized_agrees_with_the_kept_redirect_for_every_kind() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(defvar lk-plain 1) (defvar lk-auto 2) (make-variable-buffer-local 'lk-auto)
      (defvar lk-explicit 3) (make-local-variable 'lk-explicit) (defvaralias 'lk-alias 'lk-plain)
      (make-local-variable 'undo-limit)").unwrap();
    let mut seen = Vec::new();
    for name in ["lk-plain", "lk-auto", "lk-explicit", "lk-alias", "undo-limit", "inhibit-modification-hooks", "undo-strong-limit", "print-length", "fill-column", "most-positive-fixnum", "never-a-variable"] {
        let slot = vm.slot(name);
        let fast = vm.localized(slot);
        let redirect = vm.variable_redirects[slot];
        let kept = matches!(vm.kept_redirect(slot), Some(VariableRedirect::Localized | VariableRedirect::LocalizedForwarded(_)));
        assert_eq!(fast, kept, "{name}: {redirect:?}");
        seen.push(std::mem::discriminant(&redirect.expect("resolved")));
    }
    for kind in [VariableRedirect::Plain, VariableRedirect::PlainWritable, VariableRedirect::Localized, VariableRedirect::Alias(0),
                 VariableRedirect::LocalizedForwarded(forwarded::Fwd::Int(0)), VariableRedirect::Forwarded(forwarded::Fwd::Int(0))] {
        assert!(seen.contains(&std::mem::discriminant(&kind)), "no case of {kind:?}");
    }
}

#[test]
fn a_killed_buffers_locals_go_with_it() {
    let mut vm = Vm::new();
    let mut counts = Vec::new();
    for _ in 0..3 {
        vm.eval_source_raw("(dotimes (i 1000) (with-temp-buffer (make-local-variable 's124-pool)))").unwrap();
        let slot = vm.slot("s124-pool");
        let redirect = vm.variable_redirects[slot];
        assert_eq!(redirect, Some(VariableRedirect::Localized));
        vm.collect(&mut []);
        assert_eq!(vm.variable_redirects[slot], redirect, "a kill retains the symbol redirect");
        assert!(vm.localized(slot));
        counts.push(vm.slots.len());
    }
    assert_eq!(counts[0], counts[2], "locals take no symbol slots: {counts:?}");
}

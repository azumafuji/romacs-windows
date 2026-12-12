//! The macro record (redesign/macro-invalidation S1): each compiled
//! function records the macro cells, alias links and compiler-macro
//! handlers it expanded through, `romacs-who-macroexpands` finds it by
//! any of them, and a write to one invalidates the dependent
//! expansions for subsequent invocations.
#[path = "support/gnu_lisp.rs"]
mod gnu_lisp;
use gnu_lisp::gnu_lisp;
use romacs_vm::Vm;
use std::path::PathBuf;

/// BODY run on GNU batch's VM, on a stack its boot fits.
fn with_gnu(body: impl FnOnce(&mut Vm) + Send + 'static) {
    std::thread::Builder::new().stack_size(256 << 20).spawn(move || body(&mut gnu_lisp(&[])))
        .unwrap().join().unwrap();
}

fn shown(vm: &mut Vm, source: &str) -> String {
    let value = vm.eval_source(source).unwrap_or_else(|e| panic!("{source}: {e}"));
    value.display().unwrap_or_else(|e| panic!("{source}: {e}"))
}

/// TEXT written as the lexical file NAME, for a load or an autoload.
fn file(name: &str, text: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("macro-record");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, format!(";;; -*- lexical-binding: t -*-\n{text}")).unwrap();
    path
}

/// Load TEXT as the lexical file NAME.
fn load(vm: &mut Vm, name: &str, text: &str) {
    vm.load_file(&file(name, text)).unwrap_or_else(|e| panic!("{name}: {e}"));
}

/// Whether `romacs-who-macroexpands` of MACRO names CALLER.
fn finds(vm: &mut Vm, macro_name: &str, caller: &str) -> bool {
    shown(vm, &format!("(and (memq '{caller} (romacs-who-macroexpands '{macro_name})) t)")) == "t"
}

#[test]
fn a_defun_records_its_macro_from_a_load_and_from_eval() {
    with_gnu(|vm| {
        load(vm, "mr-defun.el", "(defmacro mr-m () 1)\n(defun mr-loaded () (mr-m))\n");
        shown(vm, "(eval '(defun mr-evaluated () (mr-m)) t)");
        shown(vm, "(mr-evaluated)");
        assert!(finds(vm, "mr-m", "mr-loaded"));
        assert!(finds(vm, "mr-m", "mr-evaluated"));
        assert!(!finds(vm, "mr-m", "car"), "only the callers");
    });
}

#[test]
fn every_link_of_an_alias_chain_is_recorded() {
    with_gnu(|vm| {
        load(vm, "mr-alias.el", "(defmacro mr-m () 1)\n(defalias 'mr-b 'mr-m)\n(defalias 'mr-a 'mr-b)\n(defun mr-f () (mr-a))\n");
        for link in ["mr-a", "mr-b", "mr-m"] {
            assert!(finds(vm, link, "mr-f"), "{link}");
        }
    });
}

#[test]
fn an_expander_s_own_macroexpansion_is_recorded_but_not_its_local_macros() {
    with_gnu(|vm| {
        load(vm, "mr-macrolet.el", "(require 'cl-lib)
(defmacro mr-m () 1)
(defmacro mr-all (form) (macroexpand-all form))
(defun mr-in-macrolet () (cl-macrolet ((mr-x () '(mr-m))) (mr-x)))
(defun mr-in-expander () (mr-all (mr-m)))\n");
        assert!(finds(vm, "mr-m", "mr-in-macrolet"));
        assert!(finds(vm, "mr-m", "mr-in-expander"));
        assert_eq!(shown(vm, "(romacs-who-macroexpands 'mr-x)"), "nil", "a cl-macrolet name is not recorded");
    });
}

#[test]
fn a_compiler_macro_records_its_head_and_handler() {
    with_gnu(|vm| {
        load(vm, "mr-compiler-macro.el", "(defun mr-target (x) (list x))
(defun mr-handler (_form x) (list 'quote (list x x)))
(put 'mr-target 'compiler-macro #'mr-handler)
(defmacro mr-all (form) (macroexpand-all form))
(defun mr-optimized () (mr-all (mr-target 1)))\n");
        assert_eq!(shown(vm, "(mr-optimized)"), "(1 1)", "the handler applied");
        assert!(finds(vm, "mr-handler", "mr-optimized"));
        assert!(finds(vm, "mr-target", "mr-optimized"));
    });
}

#[test]
fn a_lazy_body_is_recorded_once_it_is_forced() {
    with_gnu(|vm| {
        load(vm, "mr-lazy.el", "(defmacro mr-m () 1)\n(defun mr-outer () (mapcar (lambda (_) (mr-m)) '(1)))\n");
        shown(vm, "(eval '(defalias 'mr-lazy (lambda () (mr-m))) t)");
        assert!(!finds(vm, "mr-m", "mr-lazy"), "held unexpanded until its first call");
        assert_eq!(shown(vm, "(list (mr-lazy) (mr-outer))"), "(1 (1))");
        assert!(finds(vm, "mr-m", "mr-lazy"));
        assert!(finds(vm, "mr-m", "mr-outer"), "through the lambda its code makes");
    });
}

#[test]
fn a_defun_under_a_top_level_macrolet_takes_the_form_s_expansions() {
    with_gnu(|vm| {
        load(vm, "mr-top-macrolet.el", "(require 'cl-lib)
(defmacro mr-m () 1)
(cl-macrolet ((mr-x () '(mr-m)))
  (defun mr-under () (mr-x)))\n");
        assert_eq!(shown(vm, "(mr-under)"), "1");
        assert!(finds(vm, "mr-m", "mr-under"));
        assert_eq!(shown(vm, "(romacs-who-macroexpands 'mr-x)"), "nil");
    });
}

/// Inspection before re-entry reports every stale expansion, including
/// indirect ones. The next call observes the replacement.
#[test]
fn a_redefinition_refreshes_both_direct_and_transitive_callers() {
    with_gnu(|vm| {
        load(vm, "mr-counter.el", "(defmacro mr-inner () 1)
(defmacro mr-outer () (list 'quote (mr-inner)))
(defun mr-direct () (mr-inner))
(defun mr-through () (mr-outer))\n");
        assert_eq!(shown(vm, "(list (mr-direct) (mr-through))"), "(1 1)");
        let before = shown(vm, "(plist-get (romacs-macro-invalidation-stats) :events)");
        shown(vm, "(defmacro mr-inner () 2)");
        let events = shown(vm, "(plist-get (romacs-macro-invalidation-stats) :events)");
        assert_eq!(events.parse::<u64>().unwrap(), before.parse::<u64>().unwrap() + 1);
        assert_eq!(shown(vm, "(let ((e (car (last (plist-get (romacs-macro-invalidation-stats) :log))))) \
                              (list (nth 0 e) (nth 1 e) (nth 2 e) (nth 4 e)))"),
                   "(mr-inner 3 2 (mr-outer))", "mr-direct, mr-outer's expander, then mr-through");
        assert_eq!(shown(vm, "(romacs-who-macroexpands 'mr-inner t)"), "(mr-direct mr-outer mr-through)");
        assert_eq!(shown(vm, "(list (mr-direct) (mr-through))"), "(2 2)");
        vm.collect_garbage();
        assert_eq!(shown(vm, "(romacs-who-macroexpands 'mr-inner)"), "(mr-direct mr-outer)");
        assert_eq!(shown(vm, "(romacs-who-macroexpands 'mr-inner t)"), "(mr-direct mr-outer mr-through)");
    });
}

/// The first expansion through an autoload that installs `a -> b -> m`
/// records all three, through Lisp's `macroexpand-1` and the `macroexpand`
/// primitive alike.
#[test]
fn a_first_expansion_through_an_autoload_records_the_chain_it_installs() {
    with_gnu(|vm| {
        let lisp = file("mr-chain-1.el", "(defmacro mr-m1 () 1)\n(defalias 'mr-b1 'mr-m1)\n(defalias 'mr-a1 'mr-b1)\n");
        let native = file("mr-chain-2.el", "(defmacro mr-m2 () 2)\n(defalias 'mr-b2 'mr-m2)\n(defalias 'mr-a2 'mr-b2)\n");
        load(vm, "mr-chain-users.el", &format!("(autoload 'mr-a1 {lisp:?} nil nil 'macro)
(autoload 'mr-a2 {native:?} nil nil 'macro)
(defmacro mr-all (form) (macroexpand-all form))
(defmacro mr-once (form) (macroexpand form))
(defun mr-via-lisp () (mr-all (mr-a1)))
(defun mr-via-primitive () (mr-once (mr-a2)))\n"));
        assert_eq!(shown(vm, "(list (mr-via-lisp) (mr-via-primitive))"), "(1 2)");
        for link in ["mr-a1", "mr-b1", "mr-m1"] {
            assert!(finds(vm, link, "mr-via-lisp"), "{link}");
        }
        for link in ["mr-a2", "mr-b2", "mr-m2"] {
            assert!(finds(vm, link, "mr-via-primitive"), "{link}");
        }
    });
}

#[test]
fn a_global_alias_to_a_local_macro_records_the_alias_alone() {
    with_gnu(|vm| {
        load(vm, "mr-local.el", "(defalias 'mr-g 'mr-x)
(defmacro mr-local (form) (macroexpand form '((mr-x . (lambda () 7)))))
(defun mr-via-alias () (mr-local (mr-g)))\n");
        assert_eq!(shown(vm, "(mr-via-alias)"), "7");
        assert!(finds(vm, "mr-g", "mr-via-alias"));
        assert_eq!(shown(vm, "(romacs-who-macroexpands 'mr-x)"), "nil", "the local binding is not a cell");
    });
}

/// A compiler macro's handler is recorded through its alias, at the
/// version it had when it ran, even one that replaces itself as it runs.
#[test]
fn a_compiler_macro_records_its_handler_as_it_resolved_it() {
    with_gnu(|vm| {
        load(vm, "mr-handlers.el", "(defun mr-target (x) (list x))
(defun mr-handler (_form x) (list 'quote (list x x)))
(defalias 'mr-h 'mr-handler)
(put 'mr-target 'compiler-macro 'mr-h)
(defun mr-target2 (x) x)
(defun mr-self (_form x) (fset 'mr-self (lambda (form &rest _) form)) (list 'quote (list x)))
(put 'mr-target2 'compiler-macro 'mr-self)
(defmacro mr-all (form) (macroexpand-all form))
(defun mr-aliased () (mr-all (mr-target 1)))
(defun mr-replaced () (mr-all (mr-target2 1)))\n");
        assert!(finds(vm, "mr-h", "mr-aliased") && finds(vm, "mr-handler", "mr-aliased"));
        assert!(finds(vm, "mr-self", "mr-replaced"));
        // The record holds the handler as it ran, not the one it installed:
        // replacing that one makes nothing stale.
        shown(vm, "(fset 'mr-self (lambda (form &rest _) form))");
        assert_eq!(shown(vm, "(let ((e (car (last (plist-get (romacs-macro-invalidation-stats) :log))))) (list (nth 0 e) (nth 1 e)))"),
                   "(mr-self 0)");
        // The first call sees the changed cell and uses the replacement.
        assert_eq!(shown(vm, "(list (mr-aliased) (mr-replaced))"), "((1 1) 1)");
    });
}

/// A handler still autoloaded at its first call is recorded as it runs:
/// the alias its file installs and the function at the alias's end.
#[test]
fn an_autoloaded_compiler_macro_handler_is_recorded_as_it_loads() {
    with_gnu(|vm| {
        let library = file("mr-cm-lib.el", "(defun mr-cm-real (_form x) (list 'quote (list x 'real)))\n(defalias 'mr-cm-h 'mr-cm-real)\n");
        load(vm, "mr-cm-users.el", &format!("(defun mr-target3 (x) x)
(autoload 'mr-cm-h {library:?})
(put 'mr-target3 'compiler-macro 'mr-cm-h)
(defmacro mr-all (form) (macroexpand-all form))
(defun mr-auto-handled () (mr-all (mr-target3 1)))\n"));
        assert_eq!(shown(vm, "(mr-auto-handled)"), "(1 real)", "the loaded handler ran");
        assert!(finds(vm, "mr-cm-h", "mr-auto-handled") && finds(vm, "mr-cm-real", "mr-auto-handled"));
    });
}

/// A handler whose first library aliases it to a second autoload is
/// recorded as it finally ran: every link the two loads installed.
#[test]
fn a_chained_autoload_handler_is_recorded_as_it_finally_runs() {
    with_gnu(|vm| {
        let second = file("mr-chain-cm-2.el", "(defun mr-ch-real (_form x) (list 'quote (list x 'chained)))\n(defalias 'mr-ch2 'mr-ch-real)\n");
        let first = file("mr-chain-cm-1.el", &format!("(autoload 'mr-ch2 {second:?})\n(defalias 'mr-ch 'mr-ch2)\n"));
        load(vm, "mr-chain-cm-users.el", &format!("(defun mr-target4 (x) x)
(autoload 'mr-ch {first:?})
(put 'mr-target4 'compiler-macro 'mr-ch)
(defmacro mr-all (form) (macroexpand-all form))
(defun mr-chain-handled () (mr-all (mr-target4 1)))\n"));
        assert_eq!(shown(vm, "(mr-chain-handled)"), "(1 chained)", "the handler at the chain's end ran");
        for link in ["mr-ch", "mr-ch2", "mr-ch-real"] {
            assert!(finds(vm, link, "mr-chain-handled"), "{link}");
        }
    });
}

/// Recording a compiler macro calls nothing Lisp can see: advice on
/// `autoload-do-load` sees the calls pinned GNU's makes for the probe's
/// own symbols, and no other. (GNU's load of the handler's file expands it
/// eagerly in Lisp, so calls naming what that file uses differ already.)
#[test]
fn recording_a_handler_calls_autoload_do_load_as_gnu_does() {
    let library = file("mr-probe-lib.el", "(defun mr-ph-real (_form x) (list 'quote (list x 'p)))\n(defalias 'mr-ph 'mr-ph-real)\n");
    let case = format!("(progn
  (defvar mr-calls nil)
  (advice-add 'autoload-do-load :before
              (lambda (_def &optional name &rest _)
                (when (memq name '(mr-tp mr-ph mr-ph-real)) (push name mr-calls))))
  (defun mr-tp (x) x)
  (autoload 'mr-ph {library:?})
  (put 'mr-tp 'compiler-macro 'mr-ph)
  (list (macroexpand-all '(mr-tp 1)) (nreverse mr-calls)))");
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(&binary)
        .args(["-Q", "--batch", "--eval", &format!("(princ (prin1-to-string {case}))")])
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    let actual = std::thread::Builder::new().stack_size(256 << 20).spawn(move || {
        let mut vm = gnu_lisp(&[]);
        let printed = vm.eval_source(&format!("(prin1-to-string {case})"))?.display()?;
        Ok::<_, String>(serde_json::from_str::<String>(&printed).unwrap_or(printed))
    }).unwrap().join().unwrap();
    assert_eq!(actual.as_deref(), Ok(expected.as_str()));
}

/// A load a compile triggers, its after-load forms included, records
/// nothing into that compile.
#[test]
fn a_load_a_compile_triggers_records_nothing_into_it() {
    with_gnu(|vm| {
        let library = file("mr-lib.el", "(defmacro mr-auto () 3)\n(macroexpand '(mr-z))\n");
        load(vm, "mr-load-users.el", &format!("(defmacro mr-z () 4)
(defvar mr-after nil)
(with-eval-after-load \"mr-lib\" (setq mr-after (macroexpand '(mr-z))))
(autoload 'mr-auto {library:?} nil nil 'macro)
(defun mr-triggers () (mr-auto))\n"));
        assert_eq!(shown(vm, "(list (mr-triggers) mr-after)"), "(3 4)");
        assert!(finds(vm, "mr-auto", "mr-triggers"));
        assert!(!finds(vm, "mr-z", "mr-triggers"));
    });
}

/// A logged write names its symbol as it was: one outside the initial
/// obarray, whose slot a collection may give another symbol, by its name.
#[test]
fn the_write_log_keeps_a_symbol_s_name() {
    with_gnu(|vm| {
        let name = shown(vm, "(let* ((ob (obarray-make)) (s (intern \"mr-ob\" ob)))
  (defalias s (cons 'macro (lambda () 1)))
  (eval (list 'defalias ''mr-obcall (list 'function (list 'lambda nil (list s)))) t)
  (mr-obcall)
  (defalias s (cons 'macro (lambda () 2)))
  (car (car (last (plist-get (romacs-macro-invalidation-stats) :log)))))");
        assert_eq!(name, "\"mr-ob\"");
    });
}

#[test]
fn require_installs_a_macro_before_its_arguments_run() {
    with_gnu(|vm| {
        let lib = file("mr-library.el", "(defmacro mr-bind (_ignored) '(setq score (+ score 9)))
(provide 'mr-library)");
        load(vm, "mr-init.el", &format!("(defvar mr-starts 0)
(defun mr-init (score)
  (let ((read-score (lambda () score)) (side 0))
    (setq mr-starts (1+ mr-starts))
    (require 'mr-library {lib:?})
    (list (mr-bind (setq side 1)) (funcall read-score) side mr-starts)))"));
        assert_eq!(shown(vm, "(mr-init 4)"), "(13 13 0 1)");
        vm.collect_garbage();
        assert_eq!(shown(vm, "(mr-init 6)"), "(15 15 0 2)");
    });
}

#[test]
fn a_void_head_is_retryable_without_evaluating_its_arguments() {
    with_gnu(|vm| {
        load(vm, "mr-undefined.el", "(defvar mr-seen 0)
(defun mr-call () (mr-missing (setq mr-seen 1)))");
        assert_eq!(shown(vm, "(condition-case e (mr-call) (error e))"), "(void-function mr-missing)");
        shown(vm, "(eval '(defmacro mr-missing (x) (list 'quote x)) t)");
        assert_eq!(shown(vm, "(list (mr-call) mr-seen)"), "((setq mr-seen 1) 0)");
    });
}

#[test]
fn old_catch_targets_survive_recursive_redefinition() {
    with_gnu(|vm| {
        load(vm, "mr-recursive.el", "(defmacro mr-value () 1)
(defun mr-loop (outer)
  (let ((x (mr-value)))
    (if outer
        (catch 'finished
          (eval '(defmacro mr-value () '(let ((y 4)) (+ 10 y))) t)
          (garbage-collect)
          (mr-loop nil)
          'miss)
      (throw 'finished (list 'ok x)))))");
        assert_eq!(shown(vm, "(mr-loop t)"), "(ok 14)");
    });
}

#[test]
fn a_saved_closure_can_mutate_a_newly_referenced_binding() {
    with_gnu(|vm| {
        load(vm, "mr-cells.el", "(defmacro mr-flex () 'one)
(defun mr-maker (one two)
  (list (lambda () (mr-flex)) (lambda () (list one two))))
(setq mr-pair (mr-maker 1 4))");
        assert_eq!(shown(vm, "(funcall (car mr-pair))"), "1");
        shown(vm, "(eval '(defmacro mr-flex () '(setq two (+ two 7))) t)");
        vm.collect_garbage();
        assert_eq!(shown(vm, "(list (funcall (car mr-pair)) (funcall (cadr mr-pair)))"), "(11 (1 11))");
    });
}

#[test]
fn an_unrelated_write_does_not_run_the_expander_again() {
    with_gnu(|vm| {
        load(vm, "mr-effects.el", "(defvar mr-expanded 0)
(defmacro mr-count (arg) (setq mr-expanded (1+ mr-expanded)) (list 'quote arg))
(defun mr-client () (mr-count untouched))");
        assert_eq!(shown(vm, "(list (mr-client) mr-expanded)"), "(untouched 1)");
        shown(vm, "(fset 'mr-unrelated (lambda () 3))");
        assert_eq!(shown(vm, "(list (mr-client) mr-expanded)"), "(untouched 1)");
        shown(vm, "(defmacro mr-count (_arg) (error \"bad-expansion\"))");
        assert_eq!(shown(vm, "(condition-case e (mr-client) (error e))"), "(error \"bad-expansion\")");
        shown(vm, "(defmacro mr-count (_arg) 99)");
        assert_eq!(shown(vm, "(mr-client)"), "99");
    });
}

#[test]
fn a_late_call_sees_effects_before_the_call_site() {
    with_gnu(|vm| {
        load(vm, "mr-late.el", "(defun mr-init-late ()
  (defun mr-now (x) (1+ x))
  (mr-now 41))");
        shown(vm, "(defmacro mr-now (_) 0)");
        assert_eq!(shown(vm, "(mr-init-late)"), "42");
    });
}

#[test]
fn an_expander_that_replaces_itself_does_not_poison_a_warm_call_site() {
    with_gnu(|vm| {
        load(vm, "mr-self-edit.el", "
(defmacro mr-m () 1)
(defmacro mr-new () 9)
(defun mr-f () (mr-m))
(defun mr-g () (mr-f))");
        assert_eq!(shown(vm, "(mr-g)"), "1");
        shown(vm, "(defmacro mr-m () (fset 'mr-m (symbol-function 'mr-new)) 2)");
        assert_eq!(shown(vm, "(list (mr-g) (mr-g) (mr-g))"), "(2 9 9)");
    });
}

#[test]
fn an_expander_reaching_a_late_macro_passes_its_stamps_to_the_caller() {
    with_gnu(|vm| {
        load(vm, "mr-forward.el", "
(defmacro mr-outer (use) (if use (mr-inner) 0))
(mr-outer nil)
(defmacro mr-inner () 1)
(defun mr-client () (mr-outer t))");
        assert_eq!(shown(vm, "(mr-client)"), "1");
        shown(vm, "(defmacro mr-inner () 2)");
        assert_eq!(shown(vm, "(mr-client)"), "2");
    });
}

#[test]
fn a_live_caller_does_not_retain_its_discarded_expansion() {
    with_gnu(|vm| {
        load(vm, "mr-large.el", "
(defmacro mr-large () (make-string 262144 ?x))
(defun mr-live () (mr-large))");
        assert_eq!(shown(vm, "(length (mr-live))"), "262144");
        vm.clear_source_cache();
        vm.collect_garbage();
        let held = vm.heap_stats().live_bytes;
        shown(vm, "(defmacro mr-large () 42)");
        assert_eq!(shown(vm, "(mr-live)"), "42");
        vm.clear_source_cache();
        vm.collect_garbage();
        let after = vm.heap_stats().live_bytes;
        assert!(after + 240_000 < held, "before {held} after {after}");
        assert_eq!(shown(vm, "(mr-live)"), "42");
    });
}

#[test]
fn an_expander_using_a_lazy_mapcar_callback_tracks_its_macros() {
    with_gnu(|vm| {
        load(vm, "mr-callback.el", "
(defmacro mr-i () 1)
(defmacro mr-o () (car (mapcar (lambda (_) (mr-i)) '(nil))))
(defun mr-c () (mr-o))");
        assert_eq!(shown(vm, "(mr-c)"), "1");
        shown(vm, "(defmacro mr-i () 2)");
        assert_eq!(shown(vm, "(mr-c)"), "2");
    });
}

#[test]
fn an_expander_can_call_its_own_previous_helper_during_reload() {
    with_gnu(|vm| {
        load(vm, "mr-helper.el", "
(defmacro mr-self () 1)
(defun mr-helper () (mr-self))");
        assert_eq!(shown(vm, "(mr-helper)"), "1");
        load(vm, "mr-reload.el", "(defmacro mr-self () (1+ (mr-helper)))");
        assert_eq!(shown(vm, "(list (mr-helper) (mr-helper))"), "(2 2)");
        shown(vm, "(defmacro mr-self () (+ 3 (mr-helper)))");
        assert_eq!(shown(vm, "(mr-helper)"), "5");
    });
}

#[test]
fn an_expander_using_a_captured_closure_tracks_its_macros() {
    with_gnu(|vm| {
        load(vm, "mr-captured.el", "
(defmacro mr-i () 1)
(let ((cb (lambda () (mr-i))))
  (fset 'mr-o (cons 'macro (lambda () (funcall cb)))))
(defun mr-c () (mr-o))");
        assert_eq!(shown(vm, "(mr-c)"), "1");
        shown(vm, "(defmacro mr-i () 2)");
        assert_eq!(shown(vm, "(mr-c)"), "2");
    });
}

#[test]
fn a_warm_alias_observes_both_a_macro_edit_and_an_alias_retarget() {
    with_gnu(|vm| {
        load(vm, "mr-alias-chain.el", "
(defmacro mr-op () 1)
(defun mr-original () (mr-op))
(defalias 'mr-first 'mr-original)
(defalias 'mr-second 'mr-first)
(defun mr-dispatch () (mr-second))");
        assert_eq!(shown(vm, "(list (mr-dispatch) (mr-dispatch))"), "(1 1)");
        shown(vm, "(defmacro mr-op () 2)");
        assert_eq!(shown(vm, "(mr-dispatch)"), "2");
        shown(vm, "(let ((x 3)) (defalias 'mr-first (lambda () x)))");
        assert_eq!(shown(vm, "(list (mr-dispatch) (mr-dispatch))"), "(3 3)");
    });
}

#[test]
fn an_unused_stale_callback_cannot_keep_replaying_an_expansion() {
    with_gnu(|vm| {
        load(vm, "mr-unused.el", "
(defvar mr-runs 0)
(defmacro mr-i () 1)
(let ((cb (lambda () (mr-i))))
  (fset 'mr-o (cons 'macro (lambda (use)
    (setq mr-runs (1+ mr-runs))
    (if use (funcall cb) mr-runs)))))
(mr-o t)
(defun mr-c () (mr-o nil))");
        assert_eq!(shown(vm, "(mr-c)"), "2");
        shown(vm, "(defmacro mr-i () 2)");
        assert_eq!(shown(vm, "(list (mr-c) (mr-c) (mr-c) mr-runs)"), "(2 2 2 2)");
    });
}

#[test]
fn refresh_exposes_the_defining_files_dialect_and_restores_the_callers() {
    with_gnu(|vm| {
        load(vm, "mr-dialect.el", "
(defmacro mr-dialect () (if lexical-binding 1 0))
(defun mr-lex () (mr-dialect))");
        let dynamic = file("mr-dynamic.el", "");
        std::fs::write(&dynamic, ";;; -*- lexical-binding: nil -*-\n(defun mr-dyn () (mr-dialect))").unwrap();
        vm.load_file(&dynamic).unwrap();
        assert_eq!(shown(vm, "(list (mr-lex) (mr-dyn))"), "(1 0)");
        shown(vm, "(defvar mr-seen nil)
            (add-variable-watcher 'lexical-binding
              (lambda (_symbol value operation _where)
                (when (eq operation 'let)
                  (push value mr-seen)
                  (garbage-collect))))");
        shown(vm, "(defmacro mr-dialect () (if lexical-binding 2 3))");
        assert_eq!(shown(vm, "(let ((lexical-binding nil)) (setq mr-seen nil)
            (list (mr-lex) lexical-binding (and (memq t mr-seen) t)))"), "(2 nil t)");
        assert_eq!(shown(vm, "(let ((lexical-binding t)) (setq mr-seen nil)
            (list (mr-dyn) lexical-binding (and (memq nil mr-seen) t)))"), "(3 t t)");
        shown(vm, "(defmacro mr-dialect () (error \"broken\"))");
        assert_eq!(shown(vm, "(let ((lexical-binding nil))
            (condition-case nil (mr-lex) (error (list 'caught lexical-binding))))"), "(caught nil)");
    });
}

#[test]
fn refresh_keeps_the_original_callee_after_unintern_and_gc() {
    with_gnu(|vm| {
        load(vm, "mr-unintern.el", "
(defun mr-target () 1)
(defmacro mr-offset () 2)
(defun mr-user () (+ (mr-offset) (mr-target)))");
        assert_eq!(shown(vm, "(mr-user)"), "3");
        shown(vm, "(advice-add 'mr-target :override (lambda () 10))");
        shown(vm, "(unintern \"mr-target\" obarray)");
        shown(vm, "(defun mr-target () 100) (defmacro mr-offset () 4)");
        vm.collect_garbage();
        assert_eq!(shown(vm, "(list (mr-user) (mr-target))"), "(14 100)");
    });
}

#[test]
fn refresh_keeps_uninterned_parameters_and_ordered_captures() {
    with_gnu(|vm| {
        load(vm, "mr-binders.el", "
(defmacro mr-value () 1)
(defun mr-arg (mr-x) (+ mr-x (mr-value)))
(defvar mr-saved
  (let ((mr-a 10) (mr-z 40))
    (lambda () (list (setq mr-a (+ mr-a (mr-value))) mr-z))))");
        assert_eq!(shown(vm, "(list (mr-arg 10) (funcall mr-saved))"), "(11 (11 40))");
        shown(vm, "(unintern \"mr-x\" obarray) (unintern \"mr-a\" obarray)");
        shown(vm, "(setq mr-x 100 mr-a 200) (defmacro mr-value () 2)");
        vm.collect_garbage();
        assert_eq!(shown(vm, "(list (mr-arg 10) (funcall mr-saved) mr-a mr-x)"), "(12 (13 40) 200 100)");
    });
}

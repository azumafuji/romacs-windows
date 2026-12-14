//! The VM's own symbols (`#:vm2-...`: a buffer's name slot, the current
//! buffer, the window replacer, the hidden subrs) are in no obarray, and no
//! Lisp name reaches them (romacs#359). `intern`, `intern-soft`, `read` and
//! `eval` of a name spelling one find an ordinary symbol instead, `mapatoms`
//! walks none of them, and `unintern` and `obarray-clear` leave them be.
use romacs_vm::Vm;
include!("support/eval_ok.rs");
use self::eval as printed;

fn vm() -> Vm {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm
}

/// Some of the VM's own symbols: a name slot, state the compiler binds,
/// state the window tree keeps, and subrs only expansions call.
const PRIVATE: [&str; 7] = ["#:vm2-buffer:hz-a", "#:vm2-current-buffer", "#:vm2-window-replacer", "#:vm2-global-keymap",
                            "#:vm2-match-buffer", "#:vm2-hash-next", "#:vm2-insert"];

/// Hand Lisp the VM's own symbol NAME as the value of `hidden-slots-test`.
fn hand_in(vm: &mut Vm, name: &str) {
    let symbol = vm.private_symbol(name).unwrap_or_else(|| panic!("the VM made {name}")).root();
    vm.declare_special_rooted("hidden-slots-test", &symbol).unwrap();
}

/// What the VM's own symbol NAME holds, as value and function, printed.
fn held(vm: &mut Vm, name: &str) -> String {
    hand_in(vm, name);
    printed(vm, "(list (if (boundp hidden-slots-test) (symbol-value hidden-slots-test) 'void)
                       (if (fboundp hidden-slots-test) (symbol-function hidden-slots-test) 'void))")
}

#[test]
fn no_lisp_name_finds_a_vm_symbol_and_mapatoms_walks_none() {
    let mut vm = vm();
    printed(&mut vm, r#"(get-buffer-create "hz-a")"#);
    let walked = r##"(let ((n 0) (all 0))
      (mapatoms (lambda (s) (setq all (1+ all))
                  (let ((name (symbol-name s))) (if (and (> (length name) 1) (string= (substring name 0 2) "#:")) (setq n (1+ n))))))
      (list n (> all 1000)))"##;
    assert_eq!(printed(&mut vm, walked), "(0 t)", "mapatoms walks no VM symbol");
    for name in PRIVATE {
        assert_eq!(printed(&mut vm, &format!(r#"(intern-soft "{name}")"#)), "nil", "{name}");
    }
    hand_in(&mut vm, "#:vm2-buffer:hz-a");
    assert_eq!(printed(&mut vm, "(list (intern-soft hidden-slots-test) (symbol-name hidden-slots-test))"),
               r##"(nil "#:vm2-buffer:hz-a")"##, "the VM's symbol is interned in no obarray");
}

/// romacs#359's four probes, under collections that move every object: the
/// symbols Lisp names are its own, and `get-buffer` answers as it did.
#[test]
fn a_buffer_s_name_slot_is_beyond_lisp() {
    let mut vm = vm();
    vm.set_gc_moving(true);
    vm.set_gc_verify(true);
    printed(&mut vm, r#"(progn (setq hz-bs (list (get-buffer-create "hz-a") (get-buffer-create "hz-b") (get-buffer-create "hz-c")
                                                  (get-buffer-create "hz-d") (get-buffer-create "hz-e")))
                              nil)"#);
    let probes = r##"(let ((a (nth 0 hz-bs)) (b (nth 1 hz-bs)) (c (nth 2 hz-bs)) (d (nth 3 hz-bs)) (e (nth 4 hz-bs)))
      (set (intern "#:vm2-buffer:hz-b") nil)
      (makunbound (intern "#:vm2-buffer:hz-c"))
      (set (intern "#:vm2-buffer:hz-d") e)
      (garbage-collect)
      (let ((made (get-buffer-create "hz-b")) (named 0) (tail (buffer-list)))
        (while tail (if (equal (buffer-name (car tail)) "hz-b") (setq named (1+ named))) (setq tail (cdr tail)))
        (list (eq (get-buffer "hz-a") a) (eq made b) named (eq (get-buffer "hz-c") c) (eq (get-buffer "hz-d") d)
              (eq (symbol-value (intern-soft "#:vm2-buffer:hz-d")) e) (boundp (intern-soft "#:vm2-buffer:hz-c")))))"##;
    assert_eq!(printed(&mut vm, probes), "(t t 1 t t t nil)");
    assert_eq!(printed(&mut vm, r#"(progn (garbage-collect) (mapcar #'buffer-name (list (get-buffer "hz-b") (get-buffer "hz-c") (get-buffer "hz-d"))))"#),
               r#"("hz-b" "hz-c" "hz-d")"#, "after a moving collection");
}

/// Every route from a Lisp name to a symbol: `intern`, the reader, `eval`
/// of a form naming it, `fset`, `makunbound` and `unintern`. The VM's own
/// symbols hold what they held, and the VM works on.
#[test]
fn no_lisp_route_writes_a_vm_symbol() {
    let mut vm = vm();
    // The VM makes the global keymap and the window replacer on use: the
    // latter at a kill once `replace-buffer-in-windows' is defined.
    printed(&mut vm, r#"(progn (get-buffer-create "hz-a") (setq hz-f (get-buffer-create "hz-f")) (current-global-map)
                              (defun replace-buffer-in-windows (&optional _buffer) nil) (kill-buffer (get-buffer-create "hz-k")) nil)"#);
    for name in PRIVATE {
        assert!(vm.private_symbol(name).is_some(), "the VM made {name}");
    }
    let before: Vec<String> = PRIVATE.iter().map(|name| held(&mut vm, name)).collect();
    let routes = r##"(progn
      (set (intern "#:vm2-current-buffer") 5)
      (makunbound (intern "#:vm2-window-replacer"))
      (set (intern "#:vm2-global-keymap") nil)
      (set (read "\\#:vm2-match-buffer") 7)
      (eval (list 'setq (intern "#:vm2-buffer:hz-a") nil))
      (eval (list 'setq (read "\\#:vm2-buffer:hz-f") nil))
      (fset (intern "#:vm2-hash-next") 'ignore)
      (fset (read "\\#:vm2-insert") 'ignore)
      (list (eq (read "\\#:vm2-match-buffer") (intern-soft "#:vm2-match-buffer"))
            (unintern "#:vm2-buffer:hz-a" obarray) (intern-soft "#:vm2-buffer:hz-a")))"##;
    assert_eq!(printed(&mut vm, routes), "(t t nil)", "the reader's symbol is the obarray's, which unintern takes");
    let after: Vec<String> = PRIVATE.iter().map(|name| held(&mut vm, name)).collect();
    assert_eq!(before, after);
    hand_in(&mut vm, "#:vm2-buffer:hz-f");
    assert_eq!(printed(&mut vm, "(unintern hidden-slots-test obarray)"), "nil", "the VM's own symbol is in no obarray");
    let works = r#"(let ((h (make-hash-table)) seen)
      (puthash 1 2 h)
      (maphash (lambda (k v) (setq seen (cons (cons k v) seen))) h)
      (list (bufferp (current-buffer)) (keymapp (current-global-map)) (eq (get-buffer "hz-f") hz-f)
            (buffer-live-p (get-buffer "hz-a")) seen
            (with-current-buffer hz-f (insert "x") (buffer-string))))"#;
    assert_eq!(printed(&mut vm, works), r#"(t t t t ((1 . 2)) "x")"#);
}

/// `obarray-clear` empties the obarray; the VM's own symbols, in none,
/// stay, so a buffer is still found by its name.
#[test]
fn clearing_the_obarray_keeps_the_vm_symbols() {
    let mut vm = vm();
    let cleared = r#"(let ((get (symbol-function 'get-buffer)) (b (get-buffer-create "hz-g")))
      (obarray-clear obarray)
      (eq (funcall get "hz-g") b))"#;
    assert_eq!(printed(&mut vm, cleared), "t");
    assert!(vm.private_symbol("#:vm2-buffer:hz-g").is_some());
}

/// A Lisp symbol whose name starts `#:` names and prints as pinned GNU's,
/// by `intern` and by the reader alike, and reads back as itself.
#[test]
fn a_lisp_symbol_spelling_a_vm_name_prints_as_gnu() {
    let mut vm = vm();
    let source = r##"(let ((a (intern "#:hz-s")) (b (read "\\#:hz-t")))
      (list (symbol-name a) (prin1-to-string a) (eq a (read (prin1-to-string a))) (format "%s" a)
            (symbol-name b) (prin1-to-string b) (eq b (read (prin1-to-string b))) (eq b (intern-soft "#:hz-t"))
            (format "%S" (list a b))))"##;
    // $ROMACS_GNU_ORACLE -Q --batch, the same form.
    assert_eq!(printed(&mut vm, source), r##"("#:hz-s" "\\#:hz-s" t "#:hz-s" "#:hz-t" "\\#:hz-t" t t "(\\#:hz-s \\#:hz-t)")"##);
}

/// Primitives that make a symbol from Lisp text, as `json-parse-string`'s
/// keys and `font-spec`'s names, intern Lisp's symbol: never the VM's own.
#[test]
fn a_primitive_interning_lisp_text_finds_no_vm_symbol() {
    let mut vm = vm();
    let source = r##"(let ((a (get-buffer-create "hz-a"))
           (alist (car (car (json-parse-string "{\"#:vm2-buffer:hz-a\":0}" :object-type 'alist))))
           (plist (car (json-parse-string "{\"#:vm2-buffer:hz-a\":0}" :object-type 'plist)))
           (family (font-get (font-spec :family "#:vm2-buffer:hz-a") :family))
           (registry (font-get (font-spec :registry "#:VM2-BUFFER:HZ-A") :registry)))
      (set alist nil) (makunbound family) (fset registry 'ignore)
      (list (eq alist (intern "#:vm2-buffer:hz-a")) (eq family alist) (eq registry alist) (symbol-name plist)
            (eq (get-buffer "hz-a") a)))"##;
    assert_eq!(printed(&mut vm, source), r#"(t t t ":#:vm2-buffer:hz-a" t)"#);
}

/// A backtrace hands Lisp no VM symbol: a call of one of the VM's own subrs
/// (`maphash`'s `#:vm2-hash-next`) shows the subr, and the VM's own dynamic
/// bindings (`with-current-buffer`'s) are no frame's locals. So a hook that
/// captures the frames can rebind nothing of the VM's.
#[test]
fn a_backtrace_hands_lisp_no_vm_symbol() {
    let mut vm = vm();
    let source = r##"(let* ((frames nil) (hz (get-buffer-create "hz-h"))
            (vm-name-p (lambda (s) (let ((n (symbol-name s))) (and (> (length n) 1) (string= (substring n 0 2) "#:")))))
            (signal-hook-function (lambda (_error _data) (unless frames (setq frames (backtrace--frames-and-locals nil))))))
      (with-current-buffer hz (condition-case nil (maphash #'ignore nil) (error nil)))
      (setq signal-hook-function nil)
      (let ((vm-named 0) (subr-frame nil) (h (make-hash-table)) seen)
        (dolist (frame frames)
          (let ((f (nth 1 frame)))
            (if (and (symbolp f) (funcall vm-name-p f)) (setq vm-named (1+ vm-named)))
            (if (and (subrp f) (equal (subr-name f) "#:vm2-hash-next")) (setq subr-frame t))
            (dolist (local (nth 4 frame))
              (when (funcall vm-name-p (car local))
                (setq vm-named (1+ vm-named)) (set (car local) nil)))
            (if (and (symbolp f) (funcall vm-name-p f)) (fset f 'ignore))))
        (puthash 1 2 h)
        (maphash (lambda (k v) (push (cons k v) seen)) h)
        (list (> (length frames) 0) vm-named subr-frame seen (bufferp (current-buffer)))))"##;
    assert_eq!(printed(&mut vm, source), "(t 0 t ((1 . 2)) t)");
}

/// A profiler log hands Lisp no VM symbol either: a sample taken while one
/// of the VM's own subrs (`maphash`'s `#:vm2-hash-next`) is on the stack
/// shows the subr.
#[test]
fn a_profiler_log_hands_lisp_no_vm_symbol() {
    let mut vm = vm();
    let source = r##"(let ((h (make-hash-table)) (vm-named 0) (subr-frame nil) log
            (vm-name-p (lambda (s) (let ((n (symbol-name s))) (and (> (length n) 1) (string= (substring n 0 2) "#:"))))))
      (puthash 1 2 h)
      (profiler-memory-start)
      (dotimes (_ 2000) (condition-case nil (maphash #'ignore nil) (error (make-string 100 ?x))))
      (setq log (profiler-memory-log))
      (profiler-memory-stop)
      (maphash (lambda (trace _count)
                 (dotimes (i (length trace))
                   (let ((f (aref trace i)))
                     (if (and (symbolp f) f (funcall vm-name-p f)) (setq vm-named (1+ vm-named)))
                     (if (and (subrp f) (equal (subr-name f) "#:vm2-hash-next")) (setq subr-frame t)))))
               log)
      (list vm-named subr-frame))"##;
    assert_eq!(printed(&mut vm, source), "(0 t)");
}

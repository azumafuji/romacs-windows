//! A closure a unit installs, as GNU's Lisp sees it (romacs#364): what
//! branches on compiled code takes the compiled branch, and what reads GNU
//! byte code (disassembly, `cl-print`'s compiled styles, help) never reads
//! its slots as such (ledger/divergences VM2-BYTECODE1).
use super::*;
use std::path::{Path, PathBuf};

/// A VM booted as GNU batch from source (`tests/support/gnu_lisp.rs`).
fn gnu_batch() -> Vm {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut vm = Vm::new();
    vm.eval_source("(setq noninteractive t)").unwrap();
    vm.set_frame_geometry(80, 25, 1, 1).unwrap();
    vm.set_load_path(&load_path(&root.join("lisp"))).unwrap();
    vm.install_lisp_prelude().unwrap();
    vm.load_file(&root.join("lisp/romacs/session/romacs-loadup-bootstrap.el")).unwrap();
    vm
}

/// GNU's installed load-path over LISP: the root, its GNU directories in
/// reverse name order with obsolete last, then Romacs's own directories
/// and bundled packages (lisp/bundled.json).
fn load_path(lisp: &Path) -> Vec<PathBuf> {
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lisp.join("bundled.json")).unwrap()).unwrap();
    let names_of = |key: &str| layout[key].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let packages = layout["packages"].as_str().unwrap().to_owned();
    let own: Vec<String> = names_of("directories").into_iter().chain(names_of("off_path")).chain([packages.clone()])
        .filter_map(|d| d.split('/').find(|part| !part.is_empty()).map(str::to_owned)).collect();
    let subdirs = |dir: &Path| {
        let mut names: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten()
            .filter(|entry| entry.path().is_dir()).filter_map(|entry| entry.file_name().into_string().ok()).collect();
        names.sort();
        names
    };
    let gnu: Vec<String> = subdirs(lisp).into_iter().rev().filter(|name| !own.contains(name) && name != "term").collect();
    let (obsolete, rest): (Vec<String>, Vec<String>) = gnu.into_iter().partition(|name| name == "obsolete");
    std::iter::once(lisp.to_path_buf())
        .chain(rest.iter().chain(&obsolete).map(|name| lisp.join(name)))
        .chain(names_of("directories").iter().map(|name| lisp.join(name)).filter(|dir| dir.is_dir()))
        .chain(subdirs(&lisp.join(&packages)).iter().map(|name| lisp.join(&packages).join(name)))
        .collect()
}

fn eval(vm: &mut Vm, source: &str) -> String {
    match vm.eval_source(source) {
        Ok(value) => value.display().unwrap(),
        Err(error) => format!("ERROR {error}"),
    }
}

#[test]
fn gnu_lisp_takes_a_units_closures_as_compiled() {
    let mut vm = gnu_batch();
    super::through_unit(&mut vm, "'(defalias 'gt-f (lambda (n) \"Add one to N.\" (+ n 1)))");
    super::through_unit(&mut vm, "'(defalias 'gt-cmd (let ((spec-var 5)) (lambda (x) (interactive (list spec-var)) x)))");
    eval(&mut vm, "(setq gt (symbol-function 'gt-f))");
    assert_eq!(eval(&mut vm, "(list (gt-f 1) (compiled-function-p gt) (byte-code-function-p gt)
        (interpreted-function-p gt) (cl-typep gt 'compiled-function) (and (cl-functionp gt) t)
        (cl-typep gt 'compiled-closure) (cl-typep gt 'closure)
        (pcase gt ((pred byte-code-function-p) 'byte-code) ((pred subrp) 'subr)
          ((pred compiled-function-p) 'compiled) (_ 'other))
        (help-function-arglist gt t))"), "(2 t nil nil t t t t compiled (n))");
    eval(&mut vm, "(progn (cl-defgeneric gt-kind (f))
        (cl-defmethod gt-kind ((_ compiled-function)) 'compiled)
        (cl-defmethod gt-kind ((_ interpreted-function)) 'interpreted)
        (cl-defgeneric gt-closure (f))
        (cl-defmethod gt-closure ((_ closure)) 'closure))");
    assert_eq!(eval(&mut vm, "(list (gt-kind gt) (gt-kind (lambda () 1)) (gt-closure gt) (gt-closure (lambda () 1)))"),
               "(compiled interpreted closure closure)");
    // `cl-print' in each style, `disassemble' and `describe-function' read
    // no byte code from it.
    assert_eq!(eval(&mut vm, "(mapcar (lambda (style) (let ((cl-print-compiled style)) (cl-prin1-to-string gt)))
        '(nil static disassemble raw))"),
        r##"("#<compiled-closure>" "#<compiled-closure>" "#<compiled-closure>" "#<compiled-closure>")"##);
    assert_eq!(eval(&mut vm, "(with-temp-buffer (disassemble gt (current-buffer))
        (list (and (string-search \"args: (n)\" (buffer-string)) t) (and (string-search \"no byte code\" (buffer-string)) t)))"), "(t t)");
    assert_eq!(eval(&mut vm, "(progn (describe-function 'gt-f)
        (with-current-buffer (help-buffer) (and (string-search \"compiled-closure\" (buffer-string)) t)))"), "t");
    // `byte-compile' finds it compiled already; `oclosure--copy' takes
    // the interpreted branch and signals on slot 1.
    assert_eq!(eval(&mut vm, "(list (eq (byte-compile 'gt-f) gt) (condition-case nil (oclosure--copy gt nil) (error 'signalled)))"), "(t signalled)");
    // Advice runs its interactive spec where the closure captured it.
    assert_eq!(eval(&mut vm, "(progn (advice-add 'gt-cmd :around (lambda (f &rest args) (apply f args)))
        (call-interactively 'gt-cmd))"), "5");
}
